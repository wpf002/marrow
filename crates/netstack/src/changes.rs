//! Which sockets somebody may wait for with success now.

/// A set of indexes below 64.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Indexes(u64);

impl Indexes {
    pub fn insert(&mut self, index: usize) {
        self.0 |= 1 << (index % 64);
    }

    pub fn iter(self) -> impl Iterator<Item = usize> {
        (0..64).filter(move |index| self.0 >> index & 1 != 0)
    }
}

/// What has changed since the last look. Each number is the index of an id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub(crate) connections: Indexes,
    pub(crate) listeners: Indexes,
    pub(crate) datagrams: Indexes,
    pub(crate) queries: Indexes,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn connections(&self) -> impl Iterator<Item = usize> + use<> {
        self.connections.iter()
    }

    pub fn listeners(&self) -> impl Iterator<Item = usize> + use<> {
        self.listeners.iter()
    }

    pub fn datagrams(&self) -> impl Iterator<Item = usize> + use<> {
        self.datagrams.iter()
    }

    pub fn queries(&self) -> impl Iterator<Item = usize> + use<> {
        self.queries.iter()
    }
}
