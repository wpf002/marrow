//! The calls for connections and listeners.

use core::time::Duration;

use abi::{Error, RawSocketAddresses, SocketAddress, limits};

use crate::outbox::Hop;
use crate::tcp::{Connection, Reset, Step};
use crate::wire::UNSPECIFIED;

use super::Stack;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionId(usize);

impl ConnectionId {
    pub fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListenerId(usize);

impl ListenerId {
    pub fn index(self) -> usize {
        self.0
    }
}

impl Stack {
    /// Begins to open a connection for a user, who has at most [`limits::USER_CONNECTIONS`] unless it
    /// is the system. [`Self::is_open`] tells how that went.
    pub fn connect(
        &mut self,
        user: u32,
        peer: SocketAddress,
        now: Duration,
    ) -> Result<ConnectionId, Error> {
        if peer.address == UNSPECIFIED || peer.port == 0 {
            return Err(Error::InvalidArgument);
        }
        let hop = self.route(peer.address)?;
        if hop == Hop::Broadcast {
            return Err(Error::Unreachable);
        }
        // With the peer's own port on this machine, the connection would open to itself.
        let is_peer = |port| hop == Hop::Loopback && port == peer.port;
        let port = self
            .choose_port(|stack, port| !stack.tcp.has_port(port) && !is_peer(port))
            .ok_or(Error::LimitReached)?;
        let local = SocketAddress::new(self.source_for(peer.address), port);
        let (generator, changes) = (&mut self.generator, &mut self.changes);
        self.tcp.connect(user, (local, peer), now, generator, changes).map(ConnectionId)
    }

    /// Whether the connection has been open. An error if the attempt failed.
    pub fn is_open(&self, id: ConnectionId) -> Result<bool, Error> {
        self.tcp.get(id.0).ok_or(Error::InvalidArgument)?.is_open()
    }

    /// With port 0 the stack chooses one. At least one connection can wait, and at most
    /// [`limits::BACKLOG`]. What arrives counts for the user.
    pub fn listen(
        &mut self,
        user: u32,
        mut local: SocketAddress,
        backlog: usize,
    ) -> Result<ListenerId, Error> {
        self.check_local(local)?;
        if local.port == 0 {
            local.port = self
                .choose_port(|stack, port| !stack.tcp.has_port(port))
                .ok_or(Error::LimitReached)?;
        }
        self.tcp.listen(user, local, backlog).map(ListenerId)
    }

    /// The oldest open connection that nobody has accepted, and its peer.
    pub fn accept(&mut self, id: ListenerId) -> Option<(ConnectionId, SocketAddress)> {
        self.tcp.accept(id.0).map(|(index, peer)| (ConnectionId(index), peer))
    }

    /// Whether [`Self::accept`] would give a connection.
    pub fn can_accept(&self, id: ListenerId) -> bool {
        self.tcp.next_to_accept(id.0).is_some()
    }

    fn change_connection<T>(
        &mut self,
        id: ConnectionId,
        action: impl FnOnce(&mut Connection) -> T,
    ) -> Result<T, Error> {
        self.tcp.get(id.0).ok_or(Error::InvalidArgument)?;
        self.tcp.change(id.0, &mut self.changes, action).ok_or(Error::InvalidArgument)
    }

    /// Gives `copy` the oldest bytes, at most `limit` and at most 16 KiB. They stay if it fails.
    pub fn read(
        &mut self,
        id: ConnectionId,
        limit: usize,
        _now: Duration,
        copy: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<Step, Error> {
        self.change_connection(id, |connection| connection.read(limit, copy))?
    }

    /// Lets `copy` fill free room of the connection, at most `limit` bytes. Nothing is sent if it
    /// fails.
    pub fn write(
        &mut self,
        id: ConnectionId,
        limit: usize,
        now: Duration,
        copy: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<Step, Error> {
        self.change_connection(id, |connection| connection.write(limit, now, copy))?
    }

    /// Whether [`Self::read`] wouldn't have to wait.
    pub fn is_readable(&self, id: ConnectionId) -> bool {
        self.tcp.get(id.0).is_none_or(Connection::is_readable)
    }

    /// Whether [`Self::write`] wouldn't have to wait.
    pub fn is_writable(&self, id: ConnectionId) -> bool {
        self.tcp.get(id.0).is_none_or(Connection::is_writable)
    }

    /// Tells the peer that nothing more comes, after what was written.
    pub fn shut_down(&mut self, id: ConnectionId, now: Duration) -> Result<(), Error> {
        self.change_connection(id, |connection| connection.shut_down(now))?
    }

    /// The id is invalid from now on. What was written is still sent, unless bytes from the peer
    /// were left unread.
    pub fn close_connection(&mut self, id: ConnectionId, now: Duration) {
        if let Ok(Some(reset)) = self.change_connection(id, |connection| connection.close(now)) {
            self.send_reset(reset);
        }
    }

    /// Connections that nobody has accepted are reset.
    pub fn close_listener(&mut self, id: ListenerId, _now: Duration) {
        self.tcp.remove_listener(id.0);
        self.change_connections(|connection| {
            (connection.listener == Some(id.0)).then(|| connection.abort())
        });
    }

    /// Does something to all connections and sends the resets that this gives.
    pub(super) fn change_connections(
        &mut self,
        mut action: impl FnMut(&mut Connection) -> Option<Reset>,
    ) {
        for index in 0..limits::CONNECTIONS {
            if let Some(reset) = self.tcp.change(index, &mut self.changes, &mut action).flatten() {
                self.send_reset(reset);
            }
        }
    }

    pub fn addresses(&self, id: ConnectionId) -> RawSocketAddresses {
        self.tcp.get(id.0).map_or_else(RawSocketAddresses::default, |connection| {
            RawSocketAddresses {
                local: connection.local.to_bits(),
                peer: connection.peer.to_bits(),
            }
        })
    }

    pub fn listener_addresses(&self, id: ListenerId) -> RawSocketAddresses {
        let local = self.tcp.listener_address(id.0).map_or(0, SocketAddress::to_bits);
        RawSocketAddresses { local, peer: 0 }
    }
}
