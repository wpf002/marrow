//! Volumes that somebody broke, by chance or on purpose.

use marrowfs::{Attributes, BLOCK_SIZE, Error, Kind, Name, NodeId, Options, Volume};

use crate::disk::{Disk, DiskError};
use crate::image::{ENTRY_SIZE, INODE_SIZE, Image, POINTER_SIZE, number};
use crate::model::{Contents, Model, Node, Operation, Pair, VolumeError, resolve};
use crate::random::Random;

const BLOCKS: usize = 1024;
const OPTIONS: Options = Options { cache_blocks: 128, is_read_only: false };
const ROOT: NodeId = Volume::<Disk>::ROOT;
/// Far more than anything here needs unless it goes around in circles.
const MOST_REQUESTS: u64 = 100_000;
const MOST_VISITS: usize = 500;

/// A volume with trees of several heights, holes, directories in each other, and enough files for
/// an inode table with pointer blocks.
fn sample() -> (Image, Model) {
    let mut random = Random::new(3);
    let mut pair = Pair::new(BLOCKS);
    for operation in [
        Operation::directory("/d"),
        Operation::directory("/d/e"),
        Operation::directory("/d/e/f"),
        Operation::directory("/empty"),
        Operation::file("/d/e/short"),
        Operation::write("/d/e/short", 0, random.bytes(100)),
        Operation::file("/d/medium"),
        Operation::write("/d/medium", 0, random.bytes(50_000)),
        Operation::file("/holes"),
        Operation::write("/holes", 5000, random.bytes(9000)),
        Operation::write("/holes", 3_000_000, random.bytes(10_000)),
    ] {
        pair.run(operation);
    }
    for number in 0..60 {
        pair.run(Operation::file(&format!("/d/{number}")));
    }
    pair.run(Operation::Sync);
    (Image { bytes: pair.volume.into_device().bytes }, pair.model)
}

struct Visitor {
    volume: Volume<Disk>,
    nodes: Vec<(NodeId, NodeId, String, Kind)>,
}

impl Visitor {
    /// Finds what can be found. A damaged volume can have circles, so this stops at some point.
    fn visit(volume: Volume<Disk>) -> Self {
        let mut visitor = Self { volume, nodes: Vec::new() };
        let mut open = vec![ROOT];
        let mut visits = 0;
        while let Some(directory) = open.pop() {
            let mut cursor = 0;
            while let Ok(Some((entry, next))) = visitor.volume.read_directory(directory, cursor) {
                visits += 1;
                if visits > MOST_VISITS {
                    return visitor;
                }
                cursor = next;
                visitor.nodes.push((directory, entry.node, entry.name().to_owned(), entry.kind));
                if entry.kind == Kind::Directory {
                    open.push(entry.node);
                }
            }
        }
        visitor
    }

    fn read_all(&mut self) {
        let mut buffer = vec![0; 70_000];
        for (directory, node, name, _) in &self.nodes {
            let name = Name::new(name).unwrap();
            let _ = self.volume.lookup(*directory, name);
            if let Ok(status) = self.volume.status(*node) {
                for offset in [0, 4000, 3_000_000, status.size.saturating_sub(50_000)] {
                    let _ = self.volume.read_at(*node, offset, &mut buffer);
                }
            }
        }
    }

    /// Changes all it finds in some way. The errors don't matter.
    fn change_all(&mut self, random: &mut Random) {
        let data = random.bytes(65_536);
        for (directory, node, name, _) in &self.nodes {
            let name = Name::new(name).unwrap();
            let (other_directory, other_node, other_name, _) =
                &self.nodes[random.index(self.nodes.len())];
            let other_name = Name::new(other_name).unwrap();
            let volume = &mut self.volume;
            let _ = match random.below(9) {
                0 | 1 => volume.write_at(*node, random.below(5_000_000), &data).map(|_| ()),
                2 => volume.write_at(*node, 10, b"small").map(|_| ()),
                3 => volume.truncate(*node),
                4 => volume.remove(*directory, name),
                5 => volume.rename(*directory, name, *other_directory, other_name),
                6 => volume.rename(*directory, name, *other_node, other_name),
                7 => volume.create(*node, other_name, Kind::File, Attributes::DEFAULT).map(|_| ()),
                _ => volume
                    .create(
                        *directory,
                        Name::new("new").unwrap(),
                        Kind::Directory,
                        Attributes::DEFAULT,
                    )
                    .map(|_| ()),
            };
        }
        for (directory, _, name, _) in self.nodes.iter().rev() {
            let _ = self.volume.remove(*directory, Name::new(name).unwrap());
        }
    }
}

/// Uses a volume in every way. Blocks that the mount found to be right must stay right.
fn use_volume(bytes: Vec<u8>, random: &mut Random) {
    let volume = match Volume::mount(Disk::from_bytes(bytes), OPTIONS) {
        Ok(volume) => volume,
        Err(error) => {
            let is_expected = matches!(
                error,
                Error::Corrupted(_) | Error::NotFormatted | Error::UnsupportedVersion(_)
            );
            assert!(is_expected, "{error}");
            return;
        }
    };
    let is_damaged = volume.damage().is_some();
    assert_eq!(volume.is_read_only(), is_damaged);
    let mut visitor = Visitor::visit(volume);
    let was_valid = visitor.volume.check().is_ok();
    assert!(!(was_valid && is_damaged));
    visitor.read_all();
    visitor.change_all(random);
    let mut volume = visitor.volume;
    let synced = volume.sync();
    assert!(volume.device_mut().requests < MOST_REQUESTS);
    if is_damaged {
        assert_eq!(volume.device_mut().pending.len(), 0);
        return;
    }
    if volume.generation() == u64::MAX {
        return;
    }
    assert_eq!((synced, volume.damage()), (Ok(()), None));
    let mut volume = Volume::mount(volume.into_device(), OPTIONS).unwrap();
    assert_eq!(volume.damage(), None);
    if was_valid {
        volume.check().unwrap();
    }
}

fn read_file(volume: &mut Volume<Disk>, path: &str) -> Result<Contents, VolumeError> {
    let node = resolve(volume, path)?;
    let size = volume.status(node)?.size;
    let mut bytes = vec![0; size as usize];
    assert_eq!(volume.read_at(node, 0, &mut bytes)?, bytes.len());
    let mut contents = Contents::default();
    contents.write(0, &bytes);
    Ok(contents)
}

#[test]
fn damage_by_chance_gives_errors_and_never_wrong_data() {
    let (image, model) = sample();
    let used = image.bytes.iter().rposition(|&byte| byte != 0xa5).unwrap();
    let mut random = Random::new(4);
    let mut noticed = 0;
    for _ in 0..400 {
        let mut bytes = image.bytes.clone();
        for _ in 0..=random.below(8) {
            bytes[random.index(used)] ^= 1 << random.below(8);
        }
        let Ok(mut volume) = Volume::mount(Disk::from_bytes(bytes.clone()), OPTIONS) else {
            noticed += 1;
            continue;
        };
        // With a broken superblock the state before is found, which is an empty volume.
        if volume.generation() > 0 {
            noticed += usize::from(volume.check().is_err());
            for (path, node) in &model.0 {
                let Node::File(expected) = node else { continue };
                match read_file(&mut volume, path) {
                    Ok(mut contents) => {
                        contents.blocks.retain(|_, block| block.iter().any(|&byte| byte != 0));
                        assert!(contents == *expected, "{path} is wrong");
                    }
                    Err(error) => assert!(matches!(error, Error::Corrupted(_)), "{error}"),
                }
            }
        }
        use_volume(bytes, &mut random);
    }
    assert!(noticed > 100, "{noticed}");
}

#[test]
fn random_metadata_with_right_checksums_is_survived() {
    let (mut image, _) = sample();
    let superblock = image.superblock();
    let inodes = image.inodes();
    let mut metadata: Vec<usize> = vec![superblock];
    metadata.extend(inodes.iter().map(|&(offset, _)| offset / BLOCK_SIZE));
    metadata.dedup();
    let table_root = number(&image.bytes[superblock * BLOCK_SIZE + 48..]) as usize;
    metadata.push(table_root);
    for &(inode, kind) in &inodes {
        if kind == 2 {
            metadata.extend(image.leaves(inode + 16, image.bytes[inode + 1]));
        }
        if image.bytes[inode + 1] > 0 {
            metadata.push(number(&image.bytes[inode + 16..]) as usize);
        }
    }
    let mut random = Random::new(7);
    for _ in 0..3000 {
        let mut broken = Image { bytes: image.bytes.clone() };
        for _ in 0..=random.below(4) {
            let start = metadata[random.index(metadata.len())] * BLOCK_SIZE;
            // The first bytes of a block are more likely to have a meaning.
            let within = if random.one_in(2) { 256 } else { BLOCK_SIZE };
            let value = random.next() as u8;
            broken.bytes[start + random.index(within)] = value;
        }
        broken.repair();
        use_volume(broken.bytes, &mut random);
    }
}

/// Every field, with the width of its values.
fn fields(image: &mut Image) -> Vec<(usize, usize)> {
    let superblock = image.superblock() * BLOCK_SIZE;
    let mut fields: Vec<(usize, usize)> =
        [(8, 4), (12, 4), (16, 8), (24, 8), (32, 8), (64, 1), (65, 1), (72, 8), (80, 8), (4088, 4)]
            .map(|(offset, width)| (superblock + offset, width))
            .to_vec();
    let mut pointers = vec![superblock + 48];
    let table = number(&image.bytes[superblock + 48..]) as usize * BLOCK_SIZE;
    pointers.extend([0, 1, 2, 5, 255].map(|index| table + index * POINTER_SIZE));
    let inodes = image.inodes();
    // Files without contents are all alike.
    let is_interesting = |image: &Image, inode: usize| number(&image.bytes[inode + 8..]) > 0;
    for &(inode, kind) in &inodes {
        if !is_interesting(image, inode) && inode != inodes[inodes.len() - 1].0 {
            continue;
        }
        fields.extend(
            [(0, 1), (1, 1), (2, 1), (8, 8), (32, 8), (40, 8), (120, 8)]
                .map(|(offset, width)| (inode + offset, width)),
        );
        pointers.push(inode + 16);
        if image.bytes[inode + 1] > 0 {
            let root = number(&image.bytes[inode + 16..]) as usize * BLOCK_SIZE;
            pointers.extend([0, 1, 2, 12, 13, 255].map(|index| root + index * POINTER_SIZE));
        }
        if kind == 2 {
            for leaf in image.leaves(inode + 16, image.bytes[inode + 1]) {
                for index in [0, 1, 30] {
                    let entry = leaf * BLOCK_SIZE + index * ENTRY_SIZE;
                    let parts = [(0, 8), (8, 1), (9, 1), (10, 1), (16, 1), (17, 8), (120, 8)];
                    fields.extend(parts.map(|(offset, width)| (entry + offset, width)));
                }
            }
        }
    }
    // Inode 0, and one that is free.
    let first_inode = inodes[0].0 - INODE_SIZE;
    fields.extend([(first_inode, 1), (inodes[inodes.len() - 1].0 + INODE_SIZE, 1)]);
    fields.extend(pointers.iter().flat_map(|pointer| [(*pointer, 8), (pointer + 12, 4)]));
    fields
}

#[test]
fn every_field_with_every_strange_value_is_survived() {
    let (mut image, _) = sample();
    let superblock = image.superblock();
    let table = number(&image.bytes[superblock * BLOCK_SIZE + 48..]);
    let first_leaf = number(&image.bytes[table as usize * BLOCK_SIZE..]);
    let mut values = vec![0, 1, 2, 3, 4, 5, 31, 32, 33, 47, 255, 256, 1023, 1024, 4096, 8192];
    values.extend([table, first_leaf, 1 << 28, 16 << 40, (16 << 40) + 1, 1 << 63]);
    values.extend([u64::MAX, u64::MAX - 1, u64::from(u32::MAX)]);
    let mut random = Random::new(8);
    for (offset, width) in fields(&mut image) {
        for value in &values {
            let mut broken = Image { bytes: image.bytes.clone() };
            broken.bytes[offset..offset + width].copy_from_slice(&value.to_le_bytes()[..width]);
            broken.repair();
            use_volume(broken.bytes, &mut random);
        }
    }
}

/// Changes the sample, repairs the checksums and returns what the mount or the check says.
fn verdict(change: impl Fn(&mut Image)) -> Result<(), VolumeError> {
    let (mut image, _) = sample();
    change(&mut image);
    image.repair();
    let mut volume = Volume::mount(Disk::from_bytes(image.bytes), OPTIONS)?;
    if let Some(damage) = volume.damage() {
        return Err(damage);
    }
    volume.check().map(|_| ())
}

fn put(image: &mut Image, offset: usize, value: u64) {
    image.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// The offset of the inode at a path, found by its number.
fn inode_offset(image: &mut Image, path: &str) -> usize {
    let mut volume = Volume::mount(Disk::from_bytes(image.bytes.clone()), OPTIONS).unwrap();
    let node = resolve(&mut volume, path).unwrap().number() as usize;
    // No inode before it is free.
    image.inodes()[node - 1].0
}

fn entry_offset(image: &mut Image, directory: &str, name: &str) -> usize {
    let inode = inode_offset(image, directory);
    let leaves = image.leaves(inode + 16, image.bytes[inode + 1]);
    let offsets =
        leaves.iter().flat_map(|leaf| (0..32).map(move |index| leaf * 4096 + index * ENTRY_SIZE));
    let mut found = offsets.filter(|&entry| {
        let length = usize::from(image.bytes[entry + 8]);
        &image.bytes[entry + 16..entry + 16 + length] == name.as_bytes()
    });
    found.next().unwrap()
}

type Damages = Vec<(&'static str, Box<dyn Fn(&mut Image)>)>;

fn damaged_inodes() -> Damages {
    let inode = |path: &'static str, field: usize, value: u64| -> Box<dyn Fn(&mut Image)> {
        Box::new(move |image| {
            let offset = inode_offset(image, path) + field;
            put(image, offset, value);
        })
    };
    vec![
        ("an inode has an unknown kind", inode("/empty", 0, 3)),
        (
            "a directory entry leads to a free inode",
            Box::new(|image| {
                let offset = inode_offset(image, "/d/7");
                image.bytes[offset..offset + INODE_SIZE].fill(0);
            }),
        ),
        ("a tree has the wrong height for its size", inode("/d/medium", 8, 5000 * 4096)),
        ("a tree goes on behind its end", inode("/d/medium", 8, 40_000)),
        ("a file has data behind its end", inode("/d/medium", 8, 49_999)),
        ("an empty file or directory has blocks", inode("/d/e/short", 8, 0)),
        ("an inode has an impossible size", inode("/d/e", 8, 4097)),
        ("a directory or the inode table has a hole", inode("/empty", 8, 4096)),
        ("a directory has an entry in another than its parent", inode("/d/e", 32, 1)),
        ("a pointer leads outside the volume", inode("/d/e/short", 16, 1024)),
        ("a pointer leads outside the volume", inode("/d/e/short", 16, 256)),
        (
            "a block has two owners",
            Box::new(|image| {
                let other = inode_offset(image, "/d/medium");
                let block = number(&image.bytes[other + 16..]);
                let offset = inode_offset(image, "/d/e/short") + 16;
                put(image, offset, block);
            }),
        ),
    ]
}

fn damaged_entries() -> Damages {
    let entry = |name: &'static str, change: fn(&mut Image, usize)| -> Box<dyn Fn(&mut Image)> {
        Box::new(move |image| {
            let offset = entry_offset(image, "/d", name);
            change(image, offset);
        })
    };
    vec![
        (
            "a directory entry has another kind than its inode",
            entry("medium", |image, offset| {
                image.bytes[offset + 9] = 2;
            }),
        ),
        (
            "a directory entry has a wrong name",
            entry("medium", |image, offset| {
                image.bytes[offset + 16] = b'/';
            }),
        ),
        (
            "a directory entry has a wrong name",
            entry("medium", |image, offset| {
                image.bytes[offset + 8] = 113;
            }),
        ),
        (
            "a directory entry has unknown bits",
            entry("medium", |image, offset| {
                image.bytes[offset + 8] = 5;
            }),
        ),
        (
            "a free directory entry isn't empty",
            entry("medium", |image, offset| {
                put(image, offset, 0);
            }),
        ),
        (
            "an inode has no directory entry",
            entry("medium", |image, offset| {
                image.bytes[offset..offset + ENTRY_SIZE].fill(0);
            }),
        ),
        (
            "a directory has a name twice",
            entry("10", |image, offset| {
                image.bytes[offset + 16] = b'2';
            }),
        ),
        (
            "an inode has two directory entries",
            entry("10", |image, offset| {
                let other = entry_offset(image, "/d", "11");
                let node = number(&image.bytes[other..]);
                put(image, offset, node);
            }),
        ),
    ]
}

/// Whoever looked the name up before would otherwise know another file than the one that goes.
#[test]
fn a_name_that_is_there_twice_is_not_removed_replaced_or_moved() {
    let (mut image, _) = sample();
    let entry = entry_offset(&mut image, "/d", "10");
    image.bytes[entry + 16] = b'2';
    image.repair();
    let mut volume = Volume::mount(Disk::from_bytes(image.bytes), OPTIONS).unwrap();
    assert_eq!(volume.damage(), None);
    let directory = resolve(&mut volume, "/d").unwrap();
    let twice = Name::new("20").unwrap();
    let once = Name::new("30").unwrap();
    let refused = Err(Error::Corrupted("a directory has a name twice"));
    let found = volume.lookup(directory, twice);
    let free_blocks = volume.free_blocks();
    assert_eq!(volume.remove(directory, twice), refused);
    assert_eq!(volume.rename(directory, twice, directory, once), refused);
    assert_eq!(volume.rename(directory, once, directory, twice), refused);
    assert_eq!(volume.lookup(directory, twice), found);
    assert_eq!(volume.free_blocks(), free_blocks);
    assert!(!volume.has_changes());
    volume.remove(directory, once).unwrap();
}

#[test]
fn the_check_names_each_kind_of_damage() {
    assert_eq!(verdict(|_| {}), Ok(()));
    for (expected, change) in damaged_inodes().into_iter().chain(damaged_entries()) {
        assert_eq!(verdict(change), Err(Error::Corrupted(expected)));
    }
}

/// Writes the checksum of a block to the pointer that leads to it.
fn repair_pointer(image: &mut Image, pointer: usize) {
    let block = number(&image.bytes[pointer..]) as usize;
    let checksum = crc32::checksum(image.block(block));
    image.bytes[pointer + 8..pointer + 12].copy_from_slice(&checksum.to_le_bytes());
}

#[test]
fn a_block_in_the_cache_is_not_given_out_for_a_wrong_checksum() {
    let (mut image, _) = sample();
    let medium = inode_offset(&mut image, "/d/medium");
    let shared = image.leaves(medium + 16, image.bytes[medium + 1])[0];
    let short = inode_offset(&mut image, "/d/e/short");
    put(&mut image, short + 16, shared as u64);
    image.repair();
    image.bytes[short + 24] ^= 1;
    let superblock = image.superblock() * BLOCK_SIZE;
    let table = number(&image.bytes[superblock + 48..]) as usize * BLOCK_SIZE;
    let table_leaf = (short / BLOCK_SIZE) as u64;
    let mut pointers = (0..BLOCK_SIZE).step_by(POINTER_SIZE).map(|offset| table + offset);
    let pointer = pointers.find(|&at| number(&image.bytes[at..]) == table_leaf).unwrap();
    repair_pointer(&mut image, pointer);
    repair_pointer(&mut image, superblock + 48);
    let block = image.block(superblock / BLOCK_SIZE);
    let checksum = crc32::checksum(&block[..4092]);
    block[4092..].copy_from_slice(&checksum.to_le_bytes());

    let mut volume = Volume::mount(Disk::from_bytes(image.bytes), OPTIONS).unwrap();
    assert_eq!(volume.damage(), Some(Error::Corrupted("a block has two owners")));
    read_file(&mut volume, "/d/medium").unwrap();
    let error = read_file(&mut volume, "/d/e/short").err();
    assert_eq!(error, Some(Error::Corrupted("a block doesn't match its checksum")));
}

#[test]
fn directories_that_contain_each_other_are_found() {
    let circle = |image: &mut Image| {
        let nodes: Vec<u64> = ["/d", "/d/e/f"]
            .iter()
            .map(|path| {
                image
                    .inodes()
                    .iter()
                    .position(|&(offset, _)| {
                        offset == inode_offset(&mut Image { bytes: image.bytes.clone() }, path)
                    })
                    .unwrap() as u64
                    + 1
            })
            .collect();
        // The entry of `/d` in the root moves to `/d/e/f`, which gets the block of `/empty/x`.
        let entry = entry_offset(image, "", "d");
        let moved = image.bytes[entry..entry + ENTRY_SIZE].to_vec();
        image.bytes[entry..entry + ENTRY_SIZE].fill(0);
        let block = image.bytes.len() / BLOCK_SIZE - 1;
        image.block(block).fill(0);
        image.block(block)[..ENTRY_SIZE].copy_from_slice(&moved);
        let last = inode_offset_by_node(image, nodes[1]);
        put(image, last + 8, 4096);
        put(image, last + 16, block as u64);
        let first = inode_offset_by_node(image, nodes[0]);
        put(image, first + 32, nodes[1]);
    };
    assert_eq!(verdict(circle), Err(Error::Corrupted("a directory lies inside itself")));

    let (mut image, _) = sample();
    let node = {
        let mut volume = Volume::mount(Disk::from_bytes(image.bytes.clone()), OPTIONS).unwrap();
        resolve(&mut volume, "/d/e").unwrap()
    };
    circle(&mut image);
    image.repair();
    let mut volume = Volume::mount(Disk::from_bytes(image.bytes), OPTIONS).unwrap();
    // The blocks are all right, so only an operation that follows the circle can notice it.
    assert_eq!(volume.damage(), None);
    let (old, new) = (Name::new("empty").unwrap(), Name::new("new").unwrap());
    let result = volume.rename(ROOT, old, node, new);
    assert_eq!(result, Err(Error::Corrupted("a directory lies inside itself")));
}

fn inode_offset_by_node(image: &mut Image, node: u64) -> usize {
    image.inodes()[node as usize - 1].0
}

#[test]
fn superblocks_are_trusted_only_as_far_as_they_are_right() {
    let (mut image, _) = sample();
    let superblock = image.superblock() * BLOCK_SIZE;
    let mount = |image: &mut Image| {
        image.repair();
        Volume::mount(Disk::from_bytes(image.bytes.clone()), OPTIONS).err()
    };
    for (offset, value, expected) in [
        (8, 3 | 4096 << 32, Error::UnsupportedVersion(3)),
        (8, 2 | 512 << 32, Error::Corrupted("the superblock has another block size")),
        (16, 1025, Error::Corrupted("the volume is larger than its device")),
        (16, 1023, Error::Corrupted("the superblock has an impossible number of blocks")),
        (16, 1 << 40, Error::Corrupted("the superblock has an impossible number of blocks")),
        (24, 8, Error::Corrupted("a superblock lies in the place of the other")),
        (64, 9, Error::Corrupted("the inode table has the wrong height")),
        (64, 1 << 8 | 1, Error::Corrupted("the superblock has unknown bits")),
        (72, 0, Error::Corrupted("the superblock has an impossible number of inodes")),
        (72, 65, Error::Corrupted("the superblock has an impossible number of inodes")),
        (72, 1 << 62, Error::Corrupted("the superblock has an impossible number of inodes")),
        (80, 1, Error::Corrupted("the superblock has unknown bits")),
    ] {
        let mut broken = Image { bytes: image.bytes.clone() };
        // The parity of the generation decides the place, so this one is made wrong on purpose.
        let value = if offset == 24 { number(&image.bytes[superblock + 24..]) + 1 } else { value };
        put(&mut broken, superblock + offset, value);
        assert_eq!(mount(&mut broken), Some(expected), "{value:#x} at {offset}");
    }
}

#[test]
fn the_last_generation_can_be_read_but_not_followed() {
    let (mut image, model) = sample();
    let superblock = image.superblock();
    // The highest number is odd and belongs to the second place.
    let mut block = image.block(superblock).to_vec();
    block[24..32].copy_from_slice(&u64::MAX.to_le_bytes());
    image.block(0).fill(0);
    image.block(256).copy_from_slice(&block);
    image.repair();
    let mut volume = Volume::mount(Disk::from_bytes(image.bytes), OPTIONS).unwrap();
    crate::model::compare(&mut volume, &model).unwrap();
    volume.create(ROOT, Name::new("new").unwrap(), Kind::File, Attributes::DEFAULT).unwrap();
    let error = Error::Corrupted("the last possible generation is reached");
    assert_eq!(volume.sync(), Err(error));
    assert!(volume.has_changes());
}

#[test]
fn cut_devices_and_noise_are_refused() {
    let (image, _) = sample();
    let cut = Disk::from_bytes(image.bytes[..1023 * BLOCK_SIZE].to_vec());
    assert_eq!(Volume::mount(cut, OPTIONS).err(), Some(Error::VolumeSize));
    let mut random = Random::new(12);
    for _ in 0..5 {
        let mut noise = random.bytes(BLOCKS * BLOCK_SIZE);
        let result = Volume::mount(Disk::from_bytes(noise.clone()), OPTIONS);
        assert_eq!(result.err(), Some(Error::NotFormatted));
        // Noise behind a valid superblock.
        for place in [0, 256 * BLOCK_SIZE] {
            noise[place..place + BLOCK_SIZE]
                .copy_from_slice(&image.bytes[place..place + BLOCK_SIZE]);
        }
        let volume = Volume::mount(Disk::from_bytes(noise.clone()), OPTIONS).unwrap();
        let expected: Error<DiskError> = Error::Corrupted("a block doesn't match its checksum");
        assert_eq!(volume.damage(), Some(expected));
        use_volume(noise, &mut random);
    }
}
