//! Volumes without room.

use marrowfs::{Attributes, Error, Kind, Name, NodeId, Volume};

use crate::disk::Disk;
use crate::model::{Operation, Pair, mount, resolve};

const BLOCKS: usize = 1024;
/// Without the superblocks and the inode table.
const EMPTY: u64 = 1024 - 3;
const KEPT: u64 = 64;
const ROOT: NodeId = Volume::<Disk>::ROOT;

/// Repeats an operation with new numbers until there is no room, and returns how often it worked.
fn fill(pair: &mut Pair, operation: impl Fn(u64) -> Operation) -> u64 {
    for number in 0.. {
        let operation = operation(number);
        match operation.apply_to_volume(&mut pair.volume) {
            Ok(()) => operation.apply_to_model(&mut pair.model).unwrap(),
            Err(error) => {
                assert_eq!(error, Error::NoSpace);
                assert!(pair.volume.free_blocks() >= KEPT);
                return number;
            }
        }
    }
    unreachable!("the volume has an end")
}

fn expect_empty(mut pair: Pair) {
    pair.run(Operation::Sync);
    assert_eq!(pair.volume.free_blocks(), EMPTY);
    let pair = pair.sync_and_remount();
    assert_eq!(pair.volume.free_blocks(), EMPTY);
}

#[test]
fn a_volume_full_of_data_gives_all_of_it_back() {
    let mut pair = Pair::new(BLOCKS);
    pair.run(Operation::file("/a"));
    let count = fill(&mut pair, |number| Operation::write("/a", number * 65_536, vec![1; 65_536]));
    assert!(count > 50, "{count}");
    let more = fill(&mut pair, |number| {
        Operation::write("/a", (count * 16 + number) * 4096, vec![2; 4096])
    });
    assert!(more < 20);
    assert!(pair.volume.free_blocks() < KEPT + 20);
    let mut pair = pair.sync_and_remount();
    pair.run(Operation::truncate("/a"));
    pair.run(Operation::remove("/a"));
    expect_empty(pair);
}

#[test]
fn a_volume_full_of_files_gives_all_blocks_back() {
    let mut pair = Pair::new(BLOCKS);
    let count = fill(&mut pair, |number| Operation::file(&format!("/{number}")));
    // Each file takes an inode and an entry, together a sixteenth of a block.
    assert!(count > (EMPTY - KEPT - 40) * 16, "{count}");
    let mut pair = pair.sync_and_remount();
    // The last one first, because each search starts at the first entry.
    for number in (0..count).rev() {
        let path = format!("/{number}");
        Operation::remove(&path).apply_to_volume(&mut pair.volume).unwrap();
        pair.model.0.remove(&path);
    }
    expect_empty(pair);
}

#[test]
fn a_volume_full_of_directories_gives_all_blocks_back() {
    let mut pair = Pair::new(BLOCKS);
    let mut path = String::new();
    let mut directory = ROOT;
    let name = Name::new("d").unwrap();
    loop {
        match pair.volume.create(directory, name, Kind::Directory, Attributes::DEFAULT) {
            Ok(node) => directory = node,
            Err(error) => break assert_eq!(error, Error::NoSpace),
        }
        path.push_str("/d");
    }
    let depth = path.len() / 2;
    assert!(depth > 800, "{depth}");
    pair.volume.sync().unwrap();
    let mut volume = mount(pair.volume.into_device());
    volume.check().unwrap();
    // A directory can't be moved below itself, however deep that is.
    let into = resolve(&mut volume, &path).unwrap();
    assert_eq!(volume.rename(ROOT, name, into, name), Err(Error::MoveIntoItself));
    while !path.is_empty() {
        path.truncate(path.len() - 2);
        let parent = resolve(&mut volume, &path).unwrap();
        volume.remove(parent, name).unwrap();
    }
    pair.volume = volume;
    expect_empty(pair);
}

#[test]
fn files_can_be_removed_one_by_one_from_a_full_volume() {
    let mut pair = Pair::new(BLOCKS);
    // Files of one block, so a removal gives back less than it needs until the next commit.
    let count = 300;
    for number in 0..count {
        pair.run(Operation::file(&format!("/{number}")));
        pair.run(Operation::write(&format!("/{number}"), 0, "x"));
    }
    pair.run(Operation::file("/rest"));
    fill(&mut pair, |number| Operation::write("/rest", number * 4096, vec![3; 4096]));
    let mut pair = pair.sync_and_remount();
    for number in 0..count {
        pair.run(Operation::remove(&format!("/{}", number * 7 % count)));
        pair.volume.sync().unwrap();
        assert!(pair.volume.free_blocks() >= KEPT);
    }
    pair.run(Operation::remove("/rest"));
    expect_empty(pair);
}
