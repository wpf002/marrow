use super::*;
use crate::fs::partition::Partition;
use crate::fs::test_disk::TestDisk;

const READ: OpenFlags = OpenFlags::READ;
const WRITE: OpenFlags = OpenFlags::WRITE;
const CREATE: OpenFlags = OpenFlags::CREATE;

fn path(text: &str) -> Path<'_> {
    Path::parse(text.as_bytes()).unwrap()
}

fn filesystem() -> FileSystem<Partition> {
    TestDisk::with_filesystem().1
}

fn write(root: &mut FileSystem<Partition>, file: &mut OpenFile, data: &[u8]) {
    root.transfer_buffer(data.len()).copy_from_slice(data);
    file.position = root.write(file, data.len()).unwrap();
}

fn make_file(root: &mut FileSystem<Partition>, name: &str, data: &[u8]) -> OpenFile {
    let mut file = root.open(SYSTEM_USER, path(name), WRITE | CREATE).unwrap();
    write(root, &mut file, data);
    file
}

fn contents(root: &mut FileSystem<Partition>, name: &str) -> Vec<u8> {
    let file = root.open(SYSTEM_USER, path(name), READ).unwrap();
    root.read(&file, TRANSFER_BYTES).unwrap().to_vec()
}

#[test]
fn flags_decide_what_open_does() {
    let mut root = filesystem();
    assert_eq!(root.open(SYSTEM_USER, path("/f"), READ).unwrap_err(), Error::NotFound);
    assert_eq!(root.open(SYSTEM_USER, path("/f"), READ | WRITE).unwrap_err(), Error::NotFound);
    let first = make_file(&mut root, "/f", b"text");
    let again = root.open(SYSTEM_USER, path("/f"), WRITE | CREATE).unwrap();
    assert_eq!((again.node, again.position, again.kind), (first.node, 0, Kind::File));
    assert_eq!(contents(&mut root, "/f"), b"text", "opening keeps the contents");
    let exclusive = WRITE | CREATE | OpenFlags::EXCLUSIVE;
    assert_eq!(
        root.open(SYSTEM_USER, path("/f"), exclusive | OpenFlags::TRUNCATE).unwrap_err(),
        Error::AlreadyExists
    );
    assert_eq!(contents(&mut root, "/f"), b"text");
    assert_eq!(
        root.open(SYSTEM_USER, path("/f"), WRITE | OpenFlags::TRUNCATE).unwrap().node,
        first.node
    );
    assert_eq!(contents(&mut root, "/f"), b"");
    assert!(root.open(SYSTEM_USER, path("/new"), exclusive).is_ok());
}

#[test]
fn directories_open_for_reading_only() {
    let mut root = filesystem();
    root.make_directory(SYSTEM_USER, path("/d")).unwrap();
    for name in ["/", "/d", "/d/"] {
        assert_eq!(root.open(SYSTEM_USER, path(name), READ).unwrap().kind, Kind::Directory);
        for flags in [WRITE, READ | WRITE, WRITE | CREATE, WRITE | OpenFlags::TRUNCATE] {
            assert_eq!(root.open(SYSTEM_USER, path(name), flags).unwrap_err(), Error::IsDirectory);
        }
        let exclusive = WRITE | CREATE | OpenFlags::EXCLUSIVE;
        assert_eq!(
            root.open(SYSTEM_USER, path(name), exclusive).unwrap_err(),
            Error::AlreadyExists
        );
        assert_eq!(root.make_directory(SYSTEM_USER, path(name)), Err(Error::AlreadyExists));
    }
    make_file(&mut root, "/f", b"");
    assert_eq!(
        root.open(SYSTEM_USER, path("/f/x"), WRITE | CREATE).unwrap_err(),
        Error::NotDirectory
    );
    assert_eq!(root.status(SYSTEM_USER, path("/f/x")).unwrap_err(), Error::NotDirectory);
    assert_eq!(root.open(SYSTEM_USER, path("/x/f"), WRITE | CREATE).unwrap_err(), Error::NotFound);
}

#[test]
fn writes_go_to_the_position_or_to_the_end() {
    let mut root = filesystem();
    let mut file = make_file(&mut root, "/f", b"abcdef");
    assert_eq!(file.position, 6);
    file.position = 2;
    write(&mut root, &mut file, b"XY");
    assert_eq!((file.position, contents(&mut root, "/f")), (4, b"abXYef".to_vec()));
    file.position = 8;
    write(&mut root, &mut file, b"z");
    assert_eq!(contents(&mut root, "/f"), b"abXYef\0\0z");
    let mut end = root.open(SYSTEM_USER, path("/f"), WRITE | OpenFlags::APPEND).unwrap();
    write(&mut root, &mut end, b"1");
    write(&mut root, &mut file, b"2");
    write(&mut root, &mut end, b"3");
    assert_eq!(end.position, 11);
    assert_eq!(contents(&mut root, "/f"), b"abXYef\0\0z23");
    file.position = i64::MAX as u64;
    assert_eq!(root.write(&file, TRANSFER_BYTES), Err(Error::FileTooLarge));
    assert_eq!(root.read(&file, TRANSFER_BYTES), Ok(&[][..]));
}

#[test]
fn what_is_open_stays() {
    let mut root = filesystem();
    let open = make_file(&mut root, "/open", b"open").node;
    let other = make_file(&mut root, "/other", b"other").node;
    root.make_directory(SYSTEM_USER, path("/d")).unwrap();
    let is_open = |node| node == open;
    assert_eq!(root.remove(SYSTEM_USER, path("/open"), is_open), Err(Error::Busy));
    assert_eq!(root.rename(SYSTEM_USER, path("/other"), path("/open"), is_open), Err(Error::Busy));
    assert_eq!(contents(&mut root, "/open"), b"open");
    assert_eq!(contents(&mut root, "/other"), b"other");
    assert_eq!(
        root.rename(SYSTEM_USER, path("/d"), path("/open"), is_open),
        Err(Error::AlreadyExists)
    );
    assert_eq!(
        root.rename(SYSTEM_USER, path("/open"), path("/open"), is_open),
        Ok(()),
        "nothing changes"
    );
    assert_eq!(root.rename(SYSTEM_USER, path("/open"), path("/d/moved"), is_open), Ok(()));
    assert_eq!(root.status(SYSTEM_USER, path("/d/moved")).unwrap().node, open);
    assert_eq!(root.rename(SYSTEM_USER, path("/d/moved"), path("/other"), is_open), Ok(()));
    assert_eq!(contents(&mut root, "/other"), b"open");
    assert_eq!(root.remove(SYSTEM_USER, path("/d"), |node| node == other), Ok(()));
}

#[test]
fn the_root_stays_where_it_is() {
    let mut root = filesystem();
    root.make_directory(SYSTEM_USER, path("/d")).unwrap();
    let nothing_is_open = |_| false;
    assert_eq!(root.remove(SYSTEM_USER, path("/"), nothing_is_open), Err(Error::Busy));
    assert_eq!(
        root.rename(SYSTEM_USER, path("/"), path("/d/x"), nothing_is_open),
        Err(Error::Busy)
    );
    assert_eq!(
        root.rename(SYSTEM_USER, path("/d"), path("/"), nothing_is_open),
        Err(Error::AlreadyExists)
    );
    assert_eq!(
        root.rename(SYSTEM_USER, path("/d"), path("/d/x"), nothing_is_open),
        Err(Error::InvalidArgument),
        "a directory can't lie in itself"
    );
    assert_eq!(
        root.rename(SYSTEM_USER, path("/x"), path("/y"), nothing_is_open),
        Err(Error::NotFound)
    );
    assert!(root.status(SYSTEM_USER, path("/d")).is_ok());
}

#[test]
fn a_program_is_read_whole_or_not_at_all() {
    let mut root = filesystem();
    let mut file = make_file(&mut root, "/p", &[1; TRANSFER_BYTES]);
    write(&mut root, &mut file, &[2; 10]);
    root.make_directory(SYSTEM_USER, path("/d")).unwrap();
    let size = TRANSFER_BYTES + 10;
    let allocate = |byte_length| Some(vec![0; byte_length]);
    let program = root.read_program(SYSTEM_USER, path("/p"), size, allocate).unwrap();
    assert_eq!(program.contents.len(), size);
    assert!(program.contents.ends_with(&[1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2]));
    let never = |_| panic!("nothing should be allocated");
    let mut fails =
        |name, size| root.read_program(SYSTEM_USER, path(name), size, never).unwrap_err();
    assert_eq!(fails("/p", size - 1), Error::BadExecutable);
    assert_eq!(fails("/d", size), Error::IsDirectory);
    assert_eq!(fails("/x", size), Error::NotFound);
    assert_eq!(root.read_program(SYSTEM_USER, path("/p"), size, |_| None), Err(Error::OutOfMemory));
}

#[test]
fn a_failing_disk_is_reported_once_until_a_commit_works() {
    let (disk, mut root) = TestDisk::with_filesystem();
    let set_error = |error| *disk.flush_error.lock().unwrap() = error;
    assert_eq!(root.commit_changes(), Ok(()));
    set_error(Some(BlockError::WritesLost));
    assert_eq!(root.commit_changes(), Ok(()), "there is nothing to commit");
    for number in 0..2 {
        make_file(&mut root, &format!("/{number}"), b"text");
        assert_eq!(root.sync(), Err(Error::WritesLost));
        assert_eq!(root.commit_changes(), Err(VolumeError::Device(BlockError::WritesLost)));
        assert_eq!(root.commit_changes(), Ok(()), "it was reported");
        assert_eq!(root.sync(), Err(Error::WritesLost), "programs always learn of it");
        set_error(None);
        assert_eq!(root.sync(), Ok(()));
        set_error(Some(BlockError::WritesLost));
    }
    *disk.write_error.lock().unwrap() = Some(BlockError::Device(3));
    make_file(&mut root, "/2", b"text");
    assert_eq!(root.sync(), Err(Error::DiskFailed));
    assert_eq!(contents(&mut root, "/2"), b"text");
}

#[test]
fn a_listing_goes_on_where_it_stopped() {
    let mut root = filesystem();
    for name in ["/a", "/b", "/c"] {
        make_file(&mut root, name, b"");
    }
    let mut directory = root.open(SYSTEM_USER, path("/"), READ).unwrap();
    let mut names = Vec::new();
    while let Some((entry, position)) = root.read_directory(&directory).unwrap() {
        names.push(entry.name().to_owned());
        directory.position = position;
        root.remove(SYSTEM_USER, path(&format!("/{}", entry.name())), |_| false).unwrap();
    }
    assert_eq!(names, ["a", "b", "c"]);
}
