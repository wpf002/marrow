//! The sockets of all processes: references, waiting, and what the calls do with them.

use super::references::References;
use super::{change, look};
use crate::descriptors::Descriptor;
use crate::memory::user_buffer::UserBuffer;
use crate::process;
use crate::sync::SpinLock;
use crate::task::{Interrupted, WaitQueue};
use crate::time;
use abi::limits::{BACKLOG, CONNECTIONS, DATAGRAM_SOCKETS, LISTENERS};
use abi::{DatagramKind, Error, RawSocketAddresses, SocketAddress};
use core::time::Duration;
use netstack::{
    Changes, ConnectionId, DatagramId, ListenerId, QUERIES, QueryId, ResolvedAddresses, Stack, Step,
};

/// A descriptor of the network. A copy is another reference only after [`retain`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Socket {
    Connection(ConnectionId),
    Listener(ListenerId),
    Datagram(DatagramId),
}

struct Table {
    connections: References<CONNECTIONS>,
    listeners: References<LISTENERS>,
    datagrams: References<DATAGRAM_SOCKETS>,
}

static TABLE: SpinLock<Table> = SpinLock::new(Table {
    connections: References::EMPTY,
    listeners: References::EMPTY,
    datagrams: References::EMPTY,
});

static CONNECTION_WAITERS: [WaitQueue; CONNECTIONS] = [const { WaitQueue::new() }; CONNECTIONS];
static LISTENER_WAITERS: [WaitQueue; LISTENERS] = [const { WaitQueue::new() }; LISTENERS];
static DATAGRAM_WAITERS: [WaitQueue; DATAGRAM_SOCKETS] =
    [const { WaitQueue::new() }; DATAGRAM_SOCKETS];
static QUERY_WAITERS: [WaitQueue; QUERIES] = [const { WaitQueue::new() }; QUERIES];

pub(super) fn wake(changes: &Changes) {
    changes.connections().for_each(|index| CONNECTION_WAITERS[index].wake_all());
    changes.listeners().for_each(|index| LISTENER_WAITERS[index].wake_all());
    changes.datagrams().for_each(|index| DATAGRAM_WAITERS[index].wake_all());
    changes.queries().for_each(|index| QUERY_WAITERS[index].wake_all());
}

/// Adds the first reference to a new socket.
fn add(socket: Socket) -> Descriptor {
    let mut table = TABLE.lock();
    match socket {
        Socket::Connection(id) => table.connections.add(id.index()),
        Socket::Listener(id) => table.listeners.add(id.index()),
        Socket::Datagram(id) => table.datagrams.add(id.index()),
    }
    Descriptor::Socket(socket)
}

pub fn retain(socket: Socket) {
    let mut table = TABLE.lock();
    match socket {
        Socket::Connection(id) => table.connections.retain(id.index()),
        Socket::Listener(id) => table.listeners.retain(id.index()),
        Socket::Datagram(id) => table.datagrams.retain(id.index()),
    }
}

/// Closes the socket if that was the last reference.
pub fn release(socket: Socket) {
    let is_last = {
        let mut table = TABLE.lock();
        match socket {
            Socket::Connection(id) => table.connections.release(id.index()),
            Socket::Listener(id) => table.listeners.release(id.index()),
            Socket::Datagram(id) => table.datagrams.release(id.index()),
        }
    };
    if is_last {
        change(|stack, now| match socket {
            Socket::Connection(id) => stack.close_connection(id, now),
            Socket::Listener(id) => stack.close_listener(id, now),
            Socket::Datagram(id) => stack.close_datagram(id),
        });
    }
}

/// `None` removes the limit. It counts for calls that begin afterwards.
pub fn set_timeout(socket: Socket, timeout: Option<Duration>) {
    let mut table = TABLE.lock();
    match socket {
        Socket::Connection(id) => table.connections.set_timeout(id.index(), timeout),
        Socket::Listener(id) => table.listeners.set_timeout(id.index(), timeout),
        Socket::Datagram(id) => table.datagrams.set_timeout(id.index(), timeout),
    }
}

/// How long one call waits in total.
struct Limit(Option<time::Instant>);

impl Limit {
    fn new(timeout: Option<Duration>) -> Self {
        Self(timeout.map(|timeout| time::now() + timeout))
    }

    fn of(socket: Socket) -> Self {
        let table = TABLE.lock();
        Self::new(match socket {
            Socket::Connection(id) => table.connections.timeout(id.index()),
            Socket::Listener(id) => table.listeners.timeout(id.index()),
            Socket::Datagram(id) => table.datagrams.timeout(id.index()),
        })
    }

    /// Another thread may use up what the wait was for, so the caller has to try again.
    fn wait(&self, queue: &WaitQueue, is_ready: impl Fn(&Stack) -> bool) -> Result<(), Error> {
        let rest = self.0.map(|end| end.duration_since(time::now()));
        match queue.wait_interruptibly(rest, || look(&is_ready)) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::TimedOut),
            Err(Interrupted) => Err(Error::Interrupted),
        }
    }
}

/// Returns an open connection.
pub fn connect(peer: SocketAddress, timeout: Option<Duration>) -> Result<Descriptor, Error> {
    let limit = Limit::new(timeout);
    let user = process::current_user();
    let id = change(|stack, now| stack.connect(user, peer, now))?;
    let waited =
        limit.wait(&CONNECTION_WAITERS[id.index()], |stack| stack.is_open(id) != Ok(false));
    match waited.and_then(|()| look(|stack| stack.is_open(id))) {
        Ok(_) => Ok(add(Socket::Connection(id))),
        Err(error) => {
            change(|stack, now| stack.close_connection(id, now));
            Err(error)
        }
    }
}

pub fn listen(local: SocketAddress, backlog: u64) -> Result<Descriptor, Error> {
    let backlog = backlog.min(BACKLOG as u64) as usize;
    let user = process::current_user();
    let id = change(|stack, _| stack.listen(user, local, backlog))?;
    Ok(add(Socket::Listener(id)))
}

/// Writes the address of the other end to `peer`. The caller has room for the descriptor.
pub fn accept(id: ListenerId, peer: &UserBuffer) -> Result<Descriptor, Error> {
    let limit = Limit::of(Socket::Listener(id));
    loop {
        let accepted = change(|stack, _| {
            if !stack.can_accept(id) {
                return Ok(None);
            }
            // If this works, so does the second write, because no other code runs in between.
            peer.write(&SocketAddress::default().to_bytes())?;
            let Some((connection, address)) = stack.accept(id) else { return Ok(None) };
            peer.write(&address.to_bytes())?;
            Ok(Some(connection))
        })?;
        if let Some(connection) = accepted {
            return Ok(add(Socket::Connection(connection)));
        }
        limit.wait(&LISTENER_WAITERS[id.index()], |stack| stack.can_accept(id))?;
    }
}

/// As [`abi::Call::Read`] on a connection.
pub fn read(id: ConnectionId, buffer: &UserBuffer) -> Result<usize, Error> {
    let limit = Limit::of(Socket::Connection(id));
    let mut count = 0;
    while count < buffer.len() {
        let step = change(|stack, now| {
            stack.read(id, buffer.len() - count, now, |bytes| {
                buffer.part(count, bytes.len()).write(bytes)
            })
        });
        match step {
            Ok(Step::Moved(moved)) => count += moved,
            Ok(Step::MustWait) if count == 0 => {
                limit.wait(&CONNECTION_WAITERS[id.index()], |stack| stack.is_readable(id))?;
            }
            Err(error) if count == 0 => return Err(error),
            Ok(Step::MustWait | Step::Ended) | Err(_) => break,
        }
    }
    Ok(count)
}

/// As [`abi::Call::Write`] on a connection.
pub fn write(id: ConnectionId, buffer: &UserBuffer) -> Result<usize, Error> {
    let limit = Limit::of(Socket::Connection(id));
    let mut count = 0;
    while count < buffer.len() {
        let step = change(|stack, now| {
            stack.write(id, buffer.len() - count, now, |room| {
                buffer.part(count, room.len()).read(room)
            })
        });
        let result = match step {
            Ok(Step::Moved(moved)) => {
                count += moved;
                Ok(())
            }
            Ok(Step::MustWait) => {
                limit.wait(&CONNECTION_WAITERS[id.index()], |stack| stack.is_writable(id))
            }
            Ok(Step::Ended) => Err(Error::BrokenPipe),
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {}
            Err(error) if count == 0 => return Err(error),
            // The next call gives the error, if it lasts.
            Err(_) => break,
        }
    }
    Ok(count)
}

pub fn shut_down(id: ConnectionId) -> Result<(), Error> {
    change(|stack, now| stack.shut_down(id, now))
}

pub fn open_datagram(kind: DatagramKind, local: SocketAddress) -> Result<Descriptor, Error> {
    let id = change(|stack, _| stack.open_datagram(kind, local))?;
    Ok(add(Socket::Datagram(id)))
}

pub fn send_to(id: DatagramId, peer: SocketAddress, buffer: &UserBuffer) -> Result<(), Error> {
    let limit = Limit::of(Socket::Datagram(id));
    while !change(|stack, now| {
        stack.send_to(id, peer, buffer.len(), now, |payload| buffer.read(payload))
    })? {
        limit.wait(&DATAGRAM_WAITERS[id.index()], |stack| stack.can_send(id))?;
    }
    Ok(())
}

/// Writes one datagram to `buffer` and its sender to `sender`. Returns how many bytes it was.
pub fn receive_from(
    id: DatagramId,
    buffer: &UserBuffer,
    sender: &UserBuffer,
) -> Result<usize, Error> {
    let limit = Limit::of(Socket::Datagram(id));
    loop {
        let received = change(|stack, _| {
            let received = stack.receive_from(id, buffer.len(), |bytes| {
                // As in `accept`.
                sender.write(&SocketAddress::default().to_bytes())?;
                buffer.start(bytes.len()).write(bytes)
            })?;
            let Some((count, address)) = received else { return Ok(None) };
            sender.write(&address.to_bytes())?;
            Ok(Some(count))
        })?;
        if let Some(count) = received {
            return Ok(count);
        }
        limit.wait(&DATAGRAM_WAITERS[id.index()], |stack| stack.can_receive(id))?;
    }
}

pub fn addresses(socket: Socket) -> RawSocketAddresses {
    look(|stack| match socket {
        Socket::Connection(id) => stack.addresses(id),
        Socket::Listener(id) => stack.listener_addresses(id),
        Socket::Datagram(id) => stack.datagram_addresses(id),
    })
}

pub fn resolve(name: &str, timeout: Option<Duration>) -> Result<ResolvedAddresses, Error> {
    let limit = Limit::new(timeout);
    let id: QueryId = change(|stack, now| stack.start_query(name, now))?;
    let waited = limit.wait(&QUERY_WAITERS[id.index()], |stack| stack.query_result(id).is_some());
    change(|stack, _| {
        let result = stack.query_result(id);
        stack.end_query(id);
        waited.and(result.unwrap_or(Err(Error::TimedOut)))
    })
}
