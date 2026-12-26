//! Volumes of the first version, whose files have no owners.

use marrowfs::{Attributes, BLOCK_SIZE, Options, Volume};
use usertests::first_version::{
    AFTER_HOLE, FILE_WITH_HOLE, HOLE_BYTES, INNER_DIRECTORY, NUMBERED_DIRECTORY, NUMBERED_FILES,
    TEXT, VOLUME_BLOCKS, for_each_block,
};

use crate::disk::Disk;
use crate::image::Image;
use crate::model::{Model, Operation, compare, mount, resolve};

const VERSION_OFFSET: usize = 8;

pub fn disk() -> Disk {
    let mut bytes = vec![0; VOLUME_BLOCKS * BLOCK_SIZE];
    for_each_block(|block, contents| {
        bytes[block * BLOCK_SIZE..][..contents.len()].copy_from_slice(contents);
    });
    Disk::from_bytes(bytes)
}

pub fn model() -> Model {
    let mut operations = vec![
        Operation::file(TEXT.0),
        Operation::write(TEXT.0, 0, TEXT.1),
        Operation::directory(NUMBERED_DIRECTORY),
        Operation::directory(INNER_DIRECTORY),
        Operation::file(FILE_WITH_HOLE),
        Operation::write(FILE_WITH_HOLE, HOLE_BYTES, AFTER_HOLE),
    ];
    for number in 0..NUMBERED_FILES {
        let path = format!("{NUMBERED_DIRECTORY}/{number}");
        operations.push(Operation::file(&path));
        operations.push(Operation::write(&path, 0, number.to_string()));
    }
    let mut model = Model::empty();
    for operation in operations {
        operation.apply_to_model(&mut model).unwrap();
    }
    model
}

fn version(disk: Disk) -> u8 {
    let mut image = Image { bytes: disk.bytes };
    let superblock = image.superblock();
    image.block(superblock)[VERSION_OFFSET]
}

fn attributes(volume: &mut Volume<Disk>, path: &str) -> Attributes {
    let node = resolve(volume, path).unwrap();
    volume.status(node).unwrap().attributes
}

#[test]
fn everything_belongs_to_the_system() {
    let mut volume = mount(disk());
    volume.check().unwrap();
    compare(&mut volume, &model()).unwrap();
    for path in ["", TEXT.0, NUMBERED_DIRECTORY, FILE_WITH_HOLE] {
        assert_eq!(attributes(&mut volume, path), Attributes { owner: 0, mode: 0o705 }, "{path}");
    }
}

#[test]
fn reading_writes_nothing() {
    let old = disk();
    for is_read_only in [false, true] {
        let options = Options { is_read_only, ..Options::default() };
        let mut volume = Volume::mount(old.clone(), options).unwrap();
        compare(&mut volume, &model()).unwrap();
        assert!(!volume.has_changes());
        volume.sync().unwrap();
        assert!(volume.into_device().bytes == old.bytes);
    }
    assert_eq!(version(old), 1);
}

#[test]
fn the_first_change_makes_it_the_current_version() {
    let mut volume = mount(disk());
    let private = Attributes { owner: 1000, mode: 0 };
    let text = resolve(&mut volume, TEXT.0).unwrap();
    volume.set_attributes(text, private).unwrap();
    volume.sync().unwrap();
    let disk = volume.into_device();
    assert_eq!(version(disk.clone()), 2);

    let mut volume = mount(disk);
    volume.check().unwrap();
    compare(&mut volume, &model()).unwrap();
    assert_eq!(attributes(&mut volume, TEXT.0), private);
    assert_eq!(attributes(&mut volume, "/many/39"), Attributes::DEFAULT);
}
