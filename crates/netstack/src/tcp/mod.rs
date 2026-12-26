//! TCP (RFC 9293): all connections and listeners.

mod buffers;
mod congestion;
mod connection;
mod output;
mod segment;
mod sequence;
mod timing;

use alloc::vec::Vec;
use core::time::Duration;

use abi::{Address, Error, SYSTEM_USER, SocketAddress, limits};

use crate::changes::Changes;
use crate::datagram::{overlap, takes};
use crate::random::{Generator, KeyedFunction};

pub(crate) use connection::Connection;
use connection::State;
pub(crate) use segment::{Reset, Segment, parse};
pub(crate) use sequence::Sequence;

/// What a call on a connection did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// This many bytes were copied.
    Moved(usize),
    /// Nothing can be done until the connection changes.
    MustWait,
    /// The peer has sent everything, and all of it was read.
    Ended,
}

struct Listener {
    local: SocketAddress,
    backlog: usize,
    user: u32,
}

pub(crate) struct Table {
    connections: Vec<Connection>,
    listeners: Vec<Option<Listener>>,
    /// For initial sequence numbers. The key is chosen for the first connection, when the
    /// generator has been stirred most.
    function: Option<KeyedFunction>,
    next_order: u64,
}

impl Table {
    pub fn new() -> Self {
        Self {
            connections: (0..limits::CONNECTIONS).map(|_| Connection::new()).collect(),
            listeners: (0..limits::LISTENERS).map(|_| None).collect(),
            function: None,
            next_order: 0,
        }
    }

    fn used(&self) -> impl Iterator<Item = &Connection> {
        self.connections.iter().filter(|connection| connection.state != State::Free)
    }

    pub fn connection_count(&self) -> usize {
        self.used().count()
    }

    pub fn half_open_count(&self) -> usize {
        self.used().filter(|connection| connection.state == State::SynReceived).count()
    }

    pub fn listener_count(&self) -> usize {
        self.listeners.iter().flatten().count()
    }

    pub fn get(&self, index: usize) -> Option<&Connection> {
        self.connections.get(index).filter(|connection| connection.is_held)
    }

    /// Passes on that a connection has changed, and empties its place if nobody needs it.
    fn settle(&mut self, index: usize, changes: &mut Changes) {
        let Some(connection) = self.connections.get_mut(index) else { return };
        if core::mem::take(&mut connection.has_changed) {
            changes.connections.insert(index);
            if let Some(listener) = connection.listener {
                changes.listeners.insert(listener);
            }
        }
        if connection.state == State::Closed && !connection.is_held {
            connection.free();
        }
    }

    /// Does something to one connection, unless its place is empty.
    pub fn change<T>(
        &mut self,
        index: usize,
        changes: &mut Changes,
        action: impl FnOnce(&mut Connection) -> T,
    ) -> Option<T> {
        let connection = self.connections.get_mut(index)?;
        if connection.state == State::Free {
            return None;
        }
        let result = action(connection);
        self.settle(index, changes);
        Some(result)
    }

    pub fn has_port(&self, port: u16) -> bool {
        self.used().any(|connection| connection.local.port == port)
            || self.listeners.iter().flatten().any(|listener| listener.local.port == port)
    }

    /// An empty place in the table. Connections that have ended and those that no program has any
    /// more make room, and half-open ones as well for a program.
    fn make_room(&mut self, is_for_program: bool, changes: &mut Changes) -> Option<usize> {
        if let Some(free) = self.connections.iter().position(|found| found.state == State::Free) {
            return Some(free);
        }
        let rank = |connection: &Connection| {
            let is_half_open = connection.state == State::SynReceived;
            match connection.state {
                State::TimeWait if connection.is_abandoned() => Some(0),
                _ if connection.is_abandoned() => Some(1),
                _ if is_for_program && is_half_open && !connection.is_held => Some(2),
                _ => None,
            }
        };
        let candidates = self.connections.iter().enumerate().filter_map(|(index, connection)| {
            rank(connection).map(|rank| (rank, connection.order, index))
        });
        let (.., index) = candidates.min()?;
        self.connections[index].end();
        self.settle(index, changes);
        Some(index)
    }

    /// Prepares a connection on an empty place.
    fn begin(
        &mut self,
        index: usize,
        (local, peer): (SocketAddress, SocketAddress),
        now: Duration,
        generator: &mut Generator,
    ) -> &mut Connection {
        const MICROSECONDS_PER_NUMBER: u128 = 4;
        let function = self.function.get_or_insert_with(|| generator.next_function());
        let clock = (now.as_micros() / MICROSECONDS_PER_NUMBER) as u32;
        let initial = Sequence(function.number(local, peer).wrapping_add(clock));
        self.next_order += 1;
        let connection = &mut self.connections[index];
        connection.open((local, peer), initial, now);
        connection.order = self.next_order;
        connection
    }

    /// Whether the user may have one more connection. Those that nobody can use any more don't count.
    fn has_share(&self, user: u32) -> bool {
        let is_counted =
            |connection: &&Connection| connection.user == user && !connection.is_abandoned();
        user == SYSTEM_USER || self.used().filter(is_counted).count() < limits::USER_CONNECTIONS
    }

    /// Ends the oldest half-open connection of the user if there is no share left without it.
    fn make_share(&mut self, user: u32, changes: &mut Changes) -> bool {
        if self.has_share(user) {
            return true;
        }
        let connections = self.connections.iter().enumerate();
        let half_open = connections.filter(|(_, connection)| {
            connection.state == State::SynReceived && !connection.is_held && connection.user == user
        });
        let Some((oldest, _)) = half_open.min_by_key(|(_, connection)| connection.order) else {
            return false;
        };
        self.connections[oldest].end();
        self.settle(oldest, changes);
        true
    }

    pub fn connect(
        &mut self,
        user: u32,
        addresses: (SocketAddress, SocketAddress),
        now: Duration,
        generator: &mut Generator,
        changes: &mut Changes,
    ) -> Result<usize, Error> {
        if !self.make_share(user, changes) {
            return Err(Error::LimitReached);
        }
        let index = self.make_room(true, changes).ok_or(Error::LimitReached)?;
        let connection = self.begin(index, addresses, now, generator);
        connection.is_held = true;
        connection.user = user;
        Ok(index)
    }

    pub fn listen(
        &mut self,
        user: u32,
        local: SocketAddress,
        backlog: usize,
    ) -> Result<usize, Error> {
        if self.listeners.iter().flatten().any(|listener| overlap(listener.local, local)) {
            return Err(Error::AddressInUse);
        }
        let index = self.listeners.iter().position(Option::is_none).ok_or(Error::LimitReached)?;
        let backlog = backlog.clamp(1, limits::BACKLOG);
        self.listeners[index] = Some(Listener { local, backlog, user });
        Ok(index)
    }

    pub fn listener_address(&self, index: usize) -> Option<SocketAddress> {
        self.listeners.get(index)?.as_ref().map(|listener| listener.local)
    }

    /// The oldest connection of the listener that is open.
    pub fn next_to_accept(&self, listener: usize) -> Option<usize> {
        let connections = self.connections.iter().enumerate();
        let open = connections.filter(|(_, connection)| {
            connection.listener == Some(listener) && !connection.is_opening()
        });
        open.min_by_key(|(_, connection)| connection.order).map(|(index, _)| index)
    }

    pub fn accept(&mut self, listener: usize) -> Option<(usize, SocketAddress)> {
        let index = self.next_to_accept(listener)?;
        let connection = &mut self.connections[index];
        connection.listener = None;
        connection.is_held = true;
        Some((index, connection.peer))
    }

    pub fn remove_listener(&mut self, listener: usize) {
        if let Some(place) = self.listeners.get_mut(listener) {
            *place = None;
        }
    }

    pub fn receive(
        &mut self,
        segment: &Segment<'_>,
        (local, peer): (SocketAddress, SocketAddress),
        now: Duration,
        generator: &mut Generator,
        changes: &mut Changes,
    ) -> Option<Reset> {
        let listener = self
            .listeners
            .iter()
            .position(|place| place.as_ref().is_some_and(|found| takes(found.local, local)));
        if let Some(index) = self.find(local, peer) {
            let connection = &mut self.connections[index];
            if listener.is_none() || !connection.gives_way_to(segment) {
                let answer = connection.receive(segment, now);
                self.settle(index, changes);
                return answer;
            }
            connection.end();
            self.settle(index, changes);
        }
        let header = &segment.header;
        let begins = header.synchronizes && header.acknowledgement.is_none() && !header.resets;
        let Some(listener) = listener.filter(|_| begins) else {
            return Reset::answer(segment, local, peer);
        };
        let user = self.listeners[listener].as_ref().map_or(SYSTEM_USER, |found| found.user);
        if self.make_room_in_backlog(listener, changes)
            && self.has_share(user)
            && let Some(index) = self.make_room(false, changes)
        {
            let connection = self.begin(index, (local, peer), now, generator);
            connection.listener = Some(listener);
            connection.user = user;
            connection.answer_open(segment);
        }
        None
    }

    fn find(&self, local: SocketAddress, peer: SocketAddress) -> Option<usize> {
        self.connections.iter().position(|connection| {
            !matches!(connection.state, State::Free | State::Closed)
                && connection.local == local
                && connection.peer == peer
        })
    }

    /// Whether the listener takes one more. A half-open connection may go for it, but its peer can
    /// believe that it is open, so many of them have to be there first.
    fn make_room_in_backlog(&mut self, listener: usize, changes: &mut Changes) -> bool {
        let Some(Some(Listener { backlog, .. })) = self.listeners.get(listener) else {
            return false;
        };
        let waiting = self.connections.iter().enumerate();
        let waiting = waiting.filter(|(_, connection)| connection.listener == Some(listener));
        let half_open = waiting.clone().filter(|(_, connection)| connection.is_opening());
        let half_open_count = half_open.clone().count();
        if waiting.count() - half_open_count >= *backlog {
            return false;
        }
        if half_open_count < limits::HALF_OPEN {
            return true;
        }
        let Some((oldest, _)) = half_open.min_by_key(|(_, connection)| connection.order) else {
            return false;
        };
        self.connections[oldest].end();
        self.settle(oldest, changes);
        true
    }

    /// Another machine says that the segment with this number didn't arrive. That ends only an
    /// attempt to open a connection, because anybody could say so.
    pub fn receive_failure(
        &mut self,
        (local, peer): (SocketAddress, SocketAddress),
        sequence: Sequence,
        error: Error,
        changes: &mut Changes,
    ) {
        if let Some(index) = self.find(local, peer) {
            let connection = &mut self.connections[index];
            if connection.is_opening() && connection.has_sent_first(sequence) {
                connection.fail(error);
                self.settle(index, changes);
            }
        }
    }

    /// The machine doesn't have the address any more.
    pub fn cut_off(&mut self, address: Address, changes: &mut Changes) {
        for index in 0..self.connections.len() {
            self.change(index, changes, |connection| {
                if connection.local.address == address && connection.state != State::Closed {
                    connection.fail(Error::Unreachable);
                }
            });
        }
    }

    /// The local and the other address of a connection that has something to send.
    pub fn sender(&self, index: usize) -> Option<(SocketAddress, SocketAddress)> {
        let connection = self.connections.get(index)?;
        connection.wants_to_send().then_some((connection.local, connection.peer))
    }

    /// Writes the next segment of a connection.
    pub fn send(&mut self, index: usize, now: Duration, target: &mut [u8]) -> Option<usize> {
        self.connections.get_mut(index)?.send(now, target)
    }

    /// Nobody has the hardware address for a connection. That ends an attempt to open one. An open
    /// one goes on as if the segments had been lost.
    pub fn miss(&mut self, index: usize, now: Duration, target: &mut [u8], changes: &mut Changes) {
        let Some(connection) = self.connections.get_mut(index) else { return };
        if connection.is_opening() {
            connection.fail(Error::Unreachable);
            self.settle(index, changes);
        } else {
            self.lose(index, now, target);
        }
    }

    /// Lets a connection send all it can, to nobody.
    pub fn lose(&mut self, index: usize, now: Duration, target: &mut [u8]) {
        if let Some(connection) = self.connections.get_mut(index) {
            while connection.send(now, target).is_some() {}
        }
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.connections.iter().filter_map(Connection::next_deadline).min()
    }
}
