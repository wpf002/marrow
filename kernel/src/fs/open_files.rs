//! The files and directories that processes have open.

use abi::limits::{OPEN_FILES, PROCESSES};
use abi::{Error, OpenFlags, Origin};
use marrowfs::{Kind, NodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenFile {
    pub node: NodeId,
    pub kind: Kind,
    pub flags: OpenFlags,
    /// In bytes, at most `i64::MAX`. For a directory, where the listing goes on.
    pub position: u64,
}

impl OpenFile {
    pub fn for_reading(self) -> Result<Self, Error> {
        match self.kind {
            Kind::Directory => Err(Error::IsDirectory),
            Kind::File => self.opened_with(OpenFlags::READ),
        }
    }

    pub fn for_writing(self) -> Result<Self, Error> {
        self.opened_with(OpenFlags::WRITE)
    }

    pub fn for_listing(self) -> Result<Self, Error> {
        match self.kind {
            Kind::Directory => Ok(self),
            Kind::File => Err(Error::NotDirectory),
        }
    }

    fn opened_with(self, access: OpenFlags) -> Result<Self, Error> {
        if self.flags.contains(access) { Ok(self) } else { Err(Error::BadDescriptor) }
    }

    /// The position after a [`abi::Call::Seek`] in something that has `size` bytes.
    pub fn seek(&self, offset: i64, origin: Origin, size: u64) -> Result<u64, Error> {
        if self.kind == Kind::Directory && (offset, origin) != (0, Origin::Start) {
            return Err(Error::InvalidArgument);
        }
        let base = match origin {
            Origin::Start => 0,
            Origin::Current => self.position,
            Origin::End => size,
        };
        base.checked_add_signed(offset)
            .filter(|position| *position <= i64::MAX as u64)
            .ok_or(Error::InvalidArgument)
    }
}

/// Every descriptor of every process can have an entry of its own, so a process never finds the table
/// full because of others.
pub const CAPACITY: usize = PROCESSES * OPEN_FILES;

/// An entry of [`OpenFileTable`]. Whoever has one holds a reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenFileId(u16);

const _: () = assert!(CAPACITY <= u16::MAX as usize);

struct Entry {
    file: OpenFile,
    references: usize,
}

/// The files that all processes have open. Descriptors that share an entry share its position.
pub struct OpenFileTable([Option<Entry>; CAPACITY]);

impl OpenFileTable {
    pub const EMPTY: Self = Self([const { None }; CAPACITY]);

    /// Adds a file with one reference. `None` if the table is full.
    pub fn insert(&mut self, file: OpenFile) -> Option<OpenFileId> {
        let free = self.0.iter().position(Option::is_none)?;
        self.0[free] = Some(Entry { file, references: 1 });
        Some(OpenFileId(free as u16))
    }

    pub fn retain(&mut self, id: OpenFileId) {
        self.entry(id).references += 1;
    }

    /// Closes the file with the last reference.
    pub fn release(&mut self, id: OpenFileId) {
        let entry = self.entry(id);
        entry.references -= 1;
        if entry.references == 0 {
            self.0[usize::from(id.0)] = None;
        }
    }

    pub fn get(&mut self, id: OpenFileId) -> OpenFile {
        self.entry(id).file
    }

    pub fn set_position(&mut self, id: OpenFileId, position: u64) {
        self.entry(id).file.position = position;
    }

    /// Whether anybody has the file or directory open.
    pub fn contains(&self, node: NodeId) -> bool {
        self.0.iter().flatten().any(|entry| entry.file.node == node)
    }

    pub fn count(&self) -> usize {
        self.0.iter().flatten().count()
    }

    fn entry(&mut self, id: OpenFileId) -> &mut Entry {
        self.0[usize::from(id.0)].as_mut().expect("a reference keeps its entry")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::path::Path;
    use crate::fs::test_disk::TestDisk;
    use abi::SYSTEM_USER;

    /// Node ids come only from a volume.
    fn open(name: &str) -> OpenFile {
        let (_, mut root) = TestDisk::with_filesystem();
        let file = OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE;
        let flags = if name == "/" { OpenFlags::READ } else { file };
        root.open(SYSTEM_USER, Path::parse(name.as_bytes()).unwrap(), flags).unwrap()
    }

    #[test]
    fn an_entry_lives_as_long_as_its_references() {
        let file = open("/f");
        let mut table = Box::new(OpenFileTable::EMPTY);
        let [first, second] = [(); 2].map(|()| table.insert(file).unwrap());
        table.retain(first);
        table.set_position(first, 5);
        assert_eq!(table.get(first).position, 5);
        assert_eq!(table.get(second).position, 0, "each entry has a position of its own");
        table.release(second);
        table.release(first);
        assert_eq!(table.get(first).position, 5);
        assert!(table.contains(file.node), "it is still open once");
        table.release(first);
        assert!(!table.contains(file.node));
        assert_eq!(table.count(), 0);
    }

    #[test]
    fn a_full_table_refuses_another_file() {
        let file = open("/f");
        let mut table = Box::new(OpenFileTable::EMPTY);
        let ids: Vec<_> = (0..CAPACITY).map(|_| table.insert(file).unwrap()).collect();
        assert_eq!(table.insert(file), None);
        table.release(ids[7]);
        assert_eq!(table.insert(file), Some(ids[7]));
    }

    #[test]
    fn access_must_have_been_asked_for() {
        let file = open("/f");
        let reader = OpenFile { flags: OpenFlags::READ, ..file };
        let writer = OpenFile { flags: OpenFlags::WRITE, ..file };
        assert_eq!(reader.for_reading(), Ok(reader));
        assert_eq!(reader.for_writing(), Err(Error::BadDescriptor));
        assert_eq!(writer.for_reading(), Err(Error::BadDescriptor));
        assert_eq!(writer.for_writing(), Ok(writer));
        assert_eq!(reader.for_listing(), Err(Error::NotDirectory));
        let directory = open("/");
        assert_eq!(directory.for_reading(), Err(Error::IsDirectory));
        assert_eq!(directory.for_writing(), Err(Error::BadDescriptor));
        assert_eq!(directory.for_listing(), Ok(directory));
    }

    #[test]
    fn positions_stay_in_range() {
        const LAST: u64 = i64::MAX as u64;
        let file = OpenFile { position: 10, ..open("/f") };
        let cases = [
            (0, Origin::Start, Some(0)),
            (7, Origin::Start, Some(7)),
            (-1, Origin::Start, None),
            (i64::MAX, Origin::Start, Some(LAST)),
            (i64::MIN, Origin::Start, None),
            (0, Origin::Current, Some(10)),
            (-10, Origin::Current, Some(0)),
            (-11, Origin::Current, None),
            (i64::MAX - 10, Origin::Current, Some(LAST)),
            (i64::MAX - 9, Origin::Current, None),
            (i64::MIN, Origin::Current, None),
            (5, Origin::End, Some(105)),
            (-100, Origin::End, Some(0)),
            (-101, Origin::End, None),
            (i64::MAX, Origin::End, None),
        ];
        for (offset, origin, expected) in cases {
            let result = file.seek(offset, origin, 100);
            assert_eq!(result, expected.ok_or(Error::InvalidArgument), "{offset} {origin:?}");
        }
        let directory = OpenFile { position: 3, ..open("/") };
        assert_eq!(directory.seek(0, Origin::Start, 0), Ok(0));
        for (offset, origin) in [(1, Origin::Start), (0, Origin::Current), (0, Origin::End)] {
            assert_eq!(directory.seek(offset, origin, 0), Err(Error::InvalidArgument));
        }
    }
}
