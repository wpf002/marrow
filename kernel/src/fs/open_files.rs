//! The files and directories that a process has open.

use abi::limits::OPEN_FILES;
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

/// A descriptor is an index.
pub struct OpenFiles([Option<OpenFile>; OPEN_FILES]);

impl OpenFiles {
    pub const EMPTY: Self = Self([None; OPEN_FILES]);

    pub fn has_room(&self) -> bool {
        self.0.iter().any(Option::is_none)
    }

    /// Returns the lowest free descriptor.
    pub fn insert(&mut self, file: OpenFile) -> Result<u64, Error> {
        let free = self.0.iter().position(Option::is_none).ok_or(Error::LimitReached)?;
        self.0[free] = Some(file);
        Ok(free as u64)
    }

    pub fn get(&self, descriptor: u64) -> Result<OpenFile, Error> {
        let index = usize::try_from(descriptor).map_err(|_| Error::BadDescriptor)?;
        self.0.get(index).copied().flatten().ok_or(Error::BadDescriptor)
    }

    pub fn set_position(&mut self, descriptor: u64, position: u64) -> Result<(), Error> {
        self.entry(descriptor)?.as_mut().ok_or(Error::BadDescriptor)?.position = position;
        Ok(())
    }

    pub fn close(&mut self, descriptor: u64) -> Result<(), Error> {
        self.entry(descriptor)?.take().map(drop).ok_or(Error::BadDescriptor)
    }

    pub fn contains(&self, node: NodeId) -> bool {
        self.0.iter().flatten().any(|file| file.node == node)
    }

    fn entry(&mut self, descriptor: u64) -> Result<&mut Option<OpenFile>, Error> {
        let index = usize::try_from(descriptor).map_err(|_| Error::BadDescriptor)?;
        self.0.get_mut(index).ok_or(Error::BadDescriptor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::path::Path;
    use crate::fs::test_disk::TestDisk;

    /// Node ids come only from a volume.
    fn open(name: &str) -> OpenFile {
        let (_, mut root) = TestDisk::with_filesystem();
        let file = OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE;
        let flags = if name == "/" { OpenFlags::READ } else { file };
        root.open(Path::parse(name.as_bytes()).unwrap(), flags).unwrap()
    }

    #[test]
    fn the_lowest_free_descriptor_is_used() {
        let file = open("/f");
        let mut files = OpenFiles::EMPTY;
        for expected in 0..OPEN_FILES as u64 {
            assert!(files.has_room());
            assert_eq!(files.insert(file), Ok(expected));
        }
        assert!(!files.has_room());
        assert_eq!(files.insert(file), Err(Error::LimitReached));
        for descriptor in [20, 7] {
            assert_eq!(files.close(descriptor), Ok(()));
            assert_eq!(files.close(descriptor), Err(Error::BadDescriptor));
            assert_eq!(files.get(descriptor), Err(Error::BadDescriptor));
            assert_eq!(files.set_position(descriptor, 1), Err(Error::BadDescriptor));
        }
        assert_eq!(files.insert(file), Ok(7));
        assert_eq!(files.insert(file), Ok(20));
        for wrong in [OPEN_FILES as u64, 1 << 32, u64::MAX] {
            assert_eq!(files.get(wrong), Err(Error::BadDescriptor));
            assert_eq!(files.close(wrong), Err(Error::BadDescriptor));
        }
    }

    #[test]
    fn every_descriptor_has_a_position_of_its_own() {
        let file = open("/f");
        let mut files = OpenFiles::EMPTY;
        let [first, second] = [(); 2].map(|()| files.insert(file).unwrap());
        files.set_position(first, 5).unwrap();
        assert_eq!(files.get(first).unwrap().position, 5);
        assert_eq!(files.get(second).unwrap().position, 0);
        files.close(first).unwrap();
        assert!(files.contains(file.node), "it is still open once");
        files.close(second).unwrap();
        assert!(!files.contains(file.node));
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
