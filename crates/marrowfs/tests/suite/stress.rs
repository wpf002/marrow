//! Random operations, compared with the model.

use marrowfs::{Attributes, Error, Kind, Options, Volume};

use crate::disk::Disk;
use crate::model::{Contents, Model, Node, Operation, Pair, compare, mount};
use crate::random::Random;

const NAMES: u64 = 12;

/// Picks one of the paths for which `is_wanted` is true.
fn pick(model: &Model, random: &mut Random, is_wanted: fn(&Node) -> bool) -> Option<String> {
    let paths: Vec<&String> =
        model.0.iter().filter(|(_, node)| is_wanted(node)).map(|(path, _)| path).collect();
    (!paths.is_empty()).then(|| paths[random.index(paths.len())].clone())
}

fn directory(model: &Model, random: &mut Random) -> String {
    pick(model, random, |node| *node == Node::Directory).unwrap()
}

fn new_path(model: &Model, random: &mut Random) -> String {
    format!("{}/{}", directory(model, random), random.below(NAMES))
}

/// Any path but the root, or now and then one that may not exist.
fn some_path(model: &Model, random: &mut Random) -> String {
    let path = pick(model, random, |_| true).unwrap();
    if path.is_empty() || random.one_in(10) { new_path(model, random) } else { path }
}

fn write(model: &Model, random: &mut Random) -> Operation {
    let Some(path) = pick(model, random, |node| *node != Node::Directory) else {
        return Operation::file(&new_path(model, random));
    };
    let size = match &model.0[&path] {
        Node::File(contents) => contents.size,
        Node::Directory => 0,
    };
    let offset = match random.below(6) {
        0 | 1 => size,
        2 => 0,
        3 => size + random.below(20_000),
        4 => random.below(400) * 4096,
        _ => random.below(size + 1),
    };
    let length = match random.below(8) {
        0 => 65536,
        1 => 4096,
        2 | 3 => random.below(30_000),
        _ => random.below(300),
    };
    Operation::write(&path, offset, random.bytes(length as usize))
}

pub fn operation(model: &Model, random: &mut Random) -> Operation {
    match random.below(20) {
        0..=2 => Operation::file(&new_path(model, random)),
        3 => Operation::directory(&new_path(model, random)),
        4..=10 => write(model, random),
        11 => Operation::truncate(&some_path(model, random)),
        12..=14 => Operation::remove(&some_path(model, random)),
        15..=17 => {
            let from = some_path(model, random);
            let to =
                if random.one_in(3) { some_path(model, random) } else { new_path(model, random) };
            Operation::rename(&from, &to)
        }
        18 => Operation::Sync,
        _ => {
            let changed = Operation::Truncate(some_path(model, random));
            if model.0.len() > 40 { changed } else { Operation::file(&new_path(model, random)) }
        }
    }
}

/// Applies an operation. If there is no room, nothing may have changed.
fn run(volume: &mut Volume<Disk>, model: &mut Model, operation: &Operation) {
    let mut changed = model.clone();
    let expected = operation.apply_to_model(&mut changed);
    match operation.apply_to_volume(volume) {
        Err(Error::NoSpace) => {
            assert!(expected.is_ok(), "{operation:.200?}");
            assert!(!matches!(operation, Operation::Truncate(_) | Operation::Remove(_)));
        }
        result => {
            assert_eq!(result, expected, "{operation:.200?}");
            *model = changed;
        }
    }
}

fn stress(seed: u64, blocks: usize, cache_blocks: usize, operations: usize) {
    let mut random = Random::new(seed);
    let mut model = Model::empty();
    let options = Options { cache_blocks, is_read_only: false };
    let mut volume = Volume::mount(Disk::formatted(blocks), options).unwrap();
    for number in 0..operations {
        let operation = operation(&model, &mut random);
        run(&mut volume, &mut model, &operation);
        if random.one_in(60) {
            compare(&mut volume, &model).unwrap_or_else(|error| panic!("{number}: {error}"));
            volume.check().unwrap();
        }
        if random.one_in(100) {
            volume.sync().unwrap();
            let free_blocks = volume.free_blocks();
            volume = Volume::mount(volume.into_device(), options).unwrap();
            assert_eq!((volume.damage(), volume.free_blocks()), (None, free_blocks));
            compare(&mut volume, &model).unwrap();
        }
    }
}

#[test]
fn random_operations_in_a_small_volume() {
    for seed in 0..4 {
        stress(seed, 1024, 128, 4000);
    }
}

#[test]
fn random_operations_with_a_large_cache() {
    for seed in 10..13 {
        stress(seed, 4096, 1024, 4000);
    }
}

#[test]
fn large_directories_and_inode_tables_grow_and_shrink() {
    let mut pair = Pair::new(4096);
    let empty = pair.volume.free_blocks();
    let path = |number: u32| format!("/files/{number}");
    pair.run(Operation::directory("/files"));
    for number in 0..9000 {
        let result = Operation::file(&path(number)).apply_to_volume(&mut pair.volume);
        assert_eq!(result, Ok(()));
        pair.model.0.insert(path(number), Node::File(Contents::default()));
    }
    let mut pair = pair.sync_and_remount();
    for number in (0..9000).rev() {
        assert_eq!(Operation::remove(&path(number)).apply_to_volume(&mut pair.volume), Ok(()));
        pair.model.0.remove(&path(number));
    }
    let mut pair = pair.sync_and_remount();
    pair.run(Operation::remove("/files"));
    pair.run(Operation::Sync);
    assert_eq!(pair.volume.free_blocks(), empty);
    pair.sync_and_remount();
}

#[test]
fn a_full_directory_takes_no_more() {
    const ENTRIES: u64 = 131_072;
    // Creating each entry would search all others first, so the test writes the directory itself.
    let mut volume = crate::image::with_full_directory();
    let directory = crate::model::resolve(&mut volume, "/full").unwrap();
    assert_eq!(volume.status(directory).unwrap().size, ENTRIES * 128);
    let name = marrowfs::Name::new("one more").unwrap();
    assert_eq!(
        volume.create(directory, name, Kind::File, Attributes::DEFAULT),
        Err(Error::DirectoryFull)
    );
    let other = marrowfs::Name::new("other").unwrap();
    let root = Volume::<Disk>::ROOT;
    assert_eq!(volume.rename(root, other, directory, name), Err(Error::DirectoryFull));
    let first = volume.read_directory(directory, 0).unwrap().unwrap().0;
    let first = marrowfs::Name::new(first.name()).unwrap();
    volume.remove(directory, first).unwrap();
    volume.rename(root, other, directory, name).unwrap();
    volume.sync().unwrap();
    mount(volume.into_device()).check().unwrap();
}
