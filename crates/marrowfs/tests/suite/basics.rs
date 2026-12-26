use marrowfs::{
    Attributes, BLOCK_SIZE, Error, Kind, Name, Options, Summary, Volume, VolumeId, WRITE_BYTES,
    format,
};

use crate::disk::{Disk, ID};
use crate::model::{Operation, Pair, mount, resolve};
use crate::random::Random;

const SMALLEST: usize = 1024;
const ROOT: marrowfs::NodeId = Volume::<Disk>::ROOT;

fn name(text: &str) -> Name<'_> {
    Name::new(text).unwrap()
}

#[test]
fn a_new_volume_is_empty() {
    let mut volume = mount(Disk::formatted(SMALLEST));
    assert_eq!((volume.id(), volume.generation(), volume.block_count()), (ID, 0, 1024));
    assert_eq!(volume.free_blocks(), 1024 - 3);
    assert_eq!(volume.check(), Ok(Summary { files: 0, directories: 1, bytes: 0 }));
    assert_eq!(volume.read_directory(ROOT, 0), Ok(None));
    assert!(!volume.has_changes() && !volume.is_read_only());
    let requests = volume.device_mut().requests;
    assert_eq!(volume.sync(), Ok(()));
    assert_eq!(volume.device_mut().requests, requests);
}

#[test]
fn volumes_of_impossible_sizes_are_refused() {
    let mut small = Disk::from_bytes(vec![0; (SMALLEST - 1) * BLOCK_SIZE]);
    assert_eq!(format(&mut small, ID), Err(Error::VolumeSize));
    assert!(small.bytes.iter().all(|&byte| byte == 0));
    assert_eq!(Volume::mount(small, Options::default()).err(), Some(Error::VolumeSize));
    let blank = Disk::from_bytes(vec![0; SMALLEST * BLOCK_SIZE]);
    assert_eq!(Volume::mount(blank, Options::default()).err(), Some(Error::NotFormatted));
}

#[test]
fn a_new_format_replaces_an_old_volume() {
    let mut pair = Pair::new(SMALLEST);
    pair.run(Operation::file("/old"));
    pair.run(Operation::Sync);
    let mut disk = pair.volume.into_device();
    let id = VolumeId([7; 16]);
    format(&mut disk, id).unwrap();
    let mut volume = mount(disk);
    assert_eq!((volume.id(), volume.generation()), (id, 0));
    assert_eq!(volume.lookup(ROOT, name("old")), Err(Error::NotFound));
}

#[test]
fn files_of_all_sizes_read_back() {
    let mut random = Random::new(1);
    let mut pair = Pair::new(2048);
    for (number, size) in [0, 1, 4095, 4096, 4097, 65536, 300_000, 1_200_000].iter().enumerate() {
        let path = format!("/file {number}");
        pair.run(Operation::file(&path));
        for (piece, data) in random.bytes(*size).chunks(WRITE_BYTES).enumerate() {
            pair.run(Operation::write(&path, (piece * WRITE_BYTES) as u64, data));
        }
    }
    pair.sync_and_remount();
}

#[test]
fn a_read_takes_any_range_and_stops_at_the_end() {
    let mut pair = Pair::new(SMALLEST);
    let data = Random::new(2).bytes(WRITE_BYTES);
    pair.run(Operation::file("/a"));
    pair.run(Operation::write("/a", 0, data.clone()));
    pair.run(Operation::write("/a", 100_000, data.clone()));
    let mut expected = data.clone();
    expected.resize(100_000, 0);
    expected.extend(&data);
    let mut pair = pair.sync_and_remount();
    let file = resolve(&mut pair.volume, "/a").unwrap();
    let ranges =
        [(0, 200_000), (4095, 2), (65_530, 40_000), (165_535, 10), (165_536, 1), (u64::MAX, 9)];
    for (offset, length) in ranges {
        let mut buffer = vec![0x5a; length];
        let count = pair.volume.read_at(file, offset, &mut buffer).unwrap();
        let start = expected.len().min(usize::try_from(offset).unwrap());
        assert_eq!(buffer[..count], expected[start..expected.len().min(start + length)]);
    }
}

#[test]
fn a_write_is_cut_to_the_most_that_one_takes() {
    let mut volume = mount(Disk::formatted(SMALLEST));
    let file = volume.create(ROOT, name("a"), Kind::File, Attributes::DEFAULT).unwrap();
    assert_eq!(volume.write_at(file, 5, &vec![1; WRITE_BYTES + 1]), Ok(WRITE_BYTES));
    assert_eq!(volume.write_at(file, 1 << 50, &[]), Ok(0));
    assert_eq!(volume.status(file).unwrap().size, 5 + WRITE_BYTES as u64);
}

#[test]
fn trees_grow_to_the_greatest_height_over_holes() {
    let mut pair = Pair::new(SMALLEST);
    pair.run(Operation::file("/a"));
    pair.run(Operation::write("/a", 10, "first"));
    for shift in [12, 20, 28, 36] {
        pair.run(Operation::write("/a", (1 << shift) - 3, "across a border"));
        pair = pair.sync_and_remount();
        pair.run(Operation::write("/a", (1 << shift) + 9000, vec![shift as u8; 9000]));
    }
    let most = 16 << 40;
    pair.run(Operation::write("/a", most - 4, "last"));
    let file = resolve(&mut pair.volume, "/a").unwrap();
    assert_eq!(pair.volume.write_at(file, most - 3, b"last"), Err(Error::FileTooLarge));
    assert_eq!(pair.volume.write_at(file, u64::MAX, b"last"), Err(Error::FileTooLarge));
    let mut pair = pair.sync_and_remount();
    pair.run(Operation::truncate("/a"));
    pair.run(Operation::remove("/a"));
    pair.run(Operation::Sync);
    assert_eq!(pair.volume.free_blocks(), 1024 - 3);
    pair.sync_and_remount();
}

#[test]
fn names_and_places_are_checked_by_every_operation() {
    let mut pair = Pair::new(SMALLEST);
    for operation in [
        Operation::directory("/d"),
        Operation::directory("/d/e"),
        Operation::file("/d/f"),
        Operation::file("/g"),
        Operation::write("/g", 0, "g"),
        // From here on each one fails or changes nothing.
        Operation::file("/d"),
        Operation::directory("/g"),
        Operation::file("/g/x"),
        Operation::remove("/d"),
        Operation::remove("/x"),
        Operation::remove("/g/x"),
        Operation::write("/d", 0, "x"),
        Operation::truncate("/d"),
        Operation::rename("/x", "/y"),
        Operation::rename("/d", "/d"),
        Operation::rename("/d", "/d/e/x"),
        Operation::rename("/d", "/d/x"),
        Operation::rename("/d", "/g"),
        Operation::rename("/g", "/d"),
        Operation::rename("/g", "/g/x"),
        Operation::rename("/d/e", "/d/f"),
    ] {
        pair.run(operation);
    }
    let mut buffer = [0; 4];
    assert_eq!(pair.volume.read_at(ROOT, 0, &mut buffer), Err(Error::IsDirectory));
    let mut pair = pair.sync_and_remount();
    let file = resolve(&mut pair.volume, "/g").unwrap();
    assert_eq!(pair.volume.read_directory(file, 0), Err(Error::NotDirectory));
}

#[test]
fn a_rename_moves_and_replaces() {
    let mut pair = Pair::new(SMALLEST);
    for operation in [
        Operation::directory("/a"),
        Operation::directory("/a/b"),
        Operation::directory("/c"),
        Operation::file("/a/b/one"),
        Operation::write("/a/b/one", 0, "one"),
        Operation::file("/two"),
        Operation::write("/two", 5000, "two"),
        Operation::rename("/a/b/one", "/a/b/uno"),
        Operation::rename("/a/b", "/c/b"),
        Operation::rename("/two", "/c/b/uno"),
        Operation::rename("/c", "/a/c"),
        Operation::rename("/a", "/z"),
    ] {
        pair.run(operation);
        pair.compare();
        pair.volume.check().unwrap();
    }
    pair.sync_and_remount();
}

#[test]
fn a_listing_goes_on_while_entries_come_and_go() {
    let mut pair = Pair::new(SMALLEST);
    for number in 0..100 {
        pair.run(Operation::file(&format!("/{number}")));
    }
    let mut cursor = 0;
    let mut seen = Vec::new();
    while let Some((entry, next)) = pair.volume.read_directory(ROOT, cursor).unwrap() {
        let number: u32 = entry.name().parse().unwrap();
        seen.push(number);
        pair.run(Operation::remove(&format!("/{number}")));
        if number.is_multiple_of(2) && number < 98 {
            pair.run(Operation::rename(
                &format!("/{}", number + 1),
                &format!("/{}", number + 1000),
            ));
        }
        cursor = next;
    }
    let expected: Vec<u32> = (0..100)
        .map(|number| if number % 2 == 1 && number < 98 { number + 999 } else { number })
        .collect();
    assert_eq!(seen, expected);
    assert_eq!(pair.volume.read_directory(ROOT, u64::MAX), Ok(None));
    pair.sync_and_remount();
}

#[test]
fn a_volume_can_be_mounted_without_changing_it() {
    let mut pair = Pair::new(SMALLEST);
    pair.run(Operation::file("/a"));
    pair.run(Operation::Sync);
    let mut disk = pair.volume.into_device();
    disk.start_recording();
    let options = Options { is_read_only: true, ..Options::default() };
    let mut volume = Volume::mount(disk, options).unwrap();
    assert!(volume.is_read_only() && volume.damage().is_none());
    let file = volume.lookup(ROOT, name("a")).unwrap().node;
    assert_eq!(volume.write_at(file, 0, b"x"), Err(Error::ReadOnly));
    assert_eq!(volume.truncate(file), Err(Error::ReadOnly));
    assert_eq!(
        volume.create(ROOT, name("b"), Kind::File, Attributes::DEFAULT),
        Err(Error::ReadOnly)
    );
    assert_eq!(volume.remove(ROOT, name("a")), Err(Error::ReadOnly));
    assert_eq!(volume.rename(ROOT, name("a"), ROOT, name("b")), Err(Error::ReadOnly));
    assert_eq!(volume.sync(), Ok(()));
    volume.check().unwrap();
    assert_eq!(volume.into_device().events.unwrap().len(), 0);
}
