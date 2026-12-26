//! Looks into the root filesystem of an image, and damages it.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;

use abi::layout::{IMAGE_END, IMAGE_START};
use marrowfs::{Attributes, BLOCK_SIZE, Kind, Name, Status, Volume, WRITE_BYTES};
use usertests::files::{
    ABSENT, BROKEN_DIRECTORY, BROKEN_FILE, BROKEN_FILE_BYTES, CROWDED, CROWDED_FILES, CROWDED_SEED,
    DIRECTORIES, FAILING_SYNC_BYTES, INTACT_BYTES, INTACT_FILE, INTACT_SEED,
    NAME_IN_BROKEN_DIRECTORY, TREE, fill_pattern,
};
use usertests::first_version;

use crate::image::{ROOT_BLOCKS, ROOT_FIRST_BLOCK};
use crate::root_volume::{PartitionFile, open_root};

pub type Root = Volume<PartitionFile>;

/// What the kernel starts after the boot.
const PROGRAM: &str = "/bin/init";
const PARTITION_START: u64 = ROOT_FIRST_BLOCK * diskimage::BLOCK_SIZE as u64;

/// Mounts the root filesystem to read it, and checks all of it.
pub fn open_checked(image: &Path) -> Result<Root, String> {
    let mut root = open_root(image, true)?;
    if let Some(damage) = root.damage() {
        return Err(format!("the root filesystem is damaged: {damage}"));
    }
    root.check().map_err(|error| format!("the root filesystem isn't consistent: {error}"))?;
    Ok(root)
}

fn name(text: &str) -> Result<Name<'_>, String> {
    Name::new(text).map_err(|error| format!("{text:?} is no name: {error:?}"))
}

/// `None` if there is nothing with this path.
pub fn find(root: &mut Root, path: &str) -> Result<Option<Status>, String> {
    let mut status = root.status(Root::ROOT).map_err(|error| error.to_string())?;
    for part in path.split('/').filter(|part| !part.is_empty()) {
        status = match root.lookup(status.node, name(part)?) {
            Ok(status) => status,
            Err(marrowfs::Error::NotFound) => return Ok(None),
            Err(error) => return Err(format!("{path}: {error}")),
        };
    }
    Ok(Some(status))
}

pub fn read_file(root: &mut Root, path: &str) -> Result<Vec<u8>, String> {
    let status = find(root, path)?.ok_or_else(|| format!("there is no {path}"))?;
    let mut contents = vec![0; status.size as usize];
    let count = root
        .read_at(status.node, 0, &mut contents)
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    if status.kind == Kind::File && count == contents.len() {
        Ok(contents)
    } else {
        Err(format!("{path} is a {:?} with {count} of {} bytes", status.kind, contents.len()))
    }
}

fn pattern(seed: u64, byte_length: usize) -> Vec<u8> {
    let mut bytes = vec![0; byte_length];
    fill_pattern(seed, 0, &mut bytes);
    bytes
}

pub fn check_file(root: &mut Root, path: &str, expected: &[u8]) -> Result<(), String> {
    let contents = read_file(root, path)?;
    if contents == expected {
        return Ok(());
    }
    let place = contents.iter().zip(expected).position(|(left, right)| left != right);
    Err(format!(
        "{path} has {} bytes, not {}, and differs first at {place:?}",
        contents.len(),
        expected.len()
    ))
}

/// Compares everything that the guest must have written.
pub fn check_tree(root: &mut Root) -> Result<(), String> {
    for file in TREE {
        let mut expected = vec![0; file.size() as usize];
        file.fill_expected(0, &mut expected);
        check_file(root, file.path, &expected)?;
    }
    for path in ABSENT {
        if find(root, path)?.is_some() {
            return Err(format!("{path} is still there"));
        }
    }
    for path in DIRECTORIES {
        if find(root, path)?.is_none_or(|status| status.kind != Kind::Directory) {
            return Err(format!("{path} is no directory"));
        }
    }
    for number in 0..CROWDED_FILES {
        let expected = pattern(CROWDED_SEED + number, number as usize * 100);
        check_file(root, &format!("{CROWDED}/{number}"), &expected)?;
    }
    Ok(())
}

/// Finds what the guest has changed on the volume of the first version.
pub fn check_first_version(root: &mut Root) -> Result<(), String> {
    for (path, contents) in [first_version::NEW, first_version::TEXT] {
        check_file(root, path, contents)?;
    }
    let text = find(root, first_version::TEXT.0)?.ok_or("the text is gone")?;
    if text.attributes.owner == first_version::NEW_OWNER {
        Ok(())
    } else {
        Err(format!("the text has {:?}", text.attributes))
    }
}

/// Checks what a program wrote before its sync gave each of these errors.
pub fn check_failing_files(root: &mut Root, errors: &[abi::Error]) -> Result<(), String> {
    for &error in errors {
        let number = (error as i64).unsigned_abs();
        check_file(root, &format!("/failing-{number}"), &pattern(number, FAILING_SYNC_BYTES))?;
    }
    Ok(())
}

fn write_file(root: &mut Root, path: &str, contents: &[u8]) -> Result<(), String> {
    let describe = |error| format!("cannot write {path}: {error}");
    let file = root
        .create(Root::ROOT, name(path.trim_start_matches('/'))?, Kind::File, Attributes::DEFAULT)
        .map_err(describe)?;
    for (index, part) in contents.chunks(WRITE_BYTES).enumerate() {
        root.write_at(file, (index * WRITE_BYTES) as u64, part).map_err(describe)?;
    }
    Ok(())
}

/// Adds a file to the top directory of an image.
pub fn add_file(image: &Path, path: &str, contents: &[u8]) -> Result<(), String> {
    let mut root = open_root(image, false)?;
    write_file(&mut root, path, contents)?;
    root.sync().map_err(|error| format!("cannot write {path}: {error}"))
}

/// Makes the file `path` the same as the file `source`, with the owner and mode that it has.
pub fn replace_file(image: &Path, path: &str, source: &str) -> Result<(), String> {
    let mut root = open_root(image, false)?;
    let contents = read_file(&mut root, source)?;
    let file = find(&mut root, path)?.ok_or_else(|| format!("there is no {path}"))?.node;
    root.truncate(file)
        .and_then(|()| root.write_at(file, 0, &contents))
        .and_then(|_| root.sync())
        .map_err(|error| format!("cannot replace {path}: {error}"))
}

/// Adds an intact file, a directory with a damaged block, which only its reader notices, and a file
/// with a damaged inode, which the mount finds.
pub fn break_volume(image: &Path) -> Result<(), String> {
    /// More than the inodes that share a block, so the damage hits none of the others.
    const FILES_BETWEEN: usize = 64;
    let mut root = open_root(image, false)?;
    let describe = |error| format!("cannot prepare the root filesystem: {error}");
    write_file(&mut root, INTACT_FILE, &pattern(INTACT_SEED, INTACT_BYTES))?;
    let directory = root
        .create(
            Root::ROOT,
            name(BROKEN_DIRECTORY.trim_start_matches('/'))?,
            Kind::Directory,
            Attributes::DEFAULT,
        )
        .map_err(describe)?;
    root.create(directory, name(NAME_IN_BROKEN_DIRECTORY)?, Kind::File, Attributes::DEFAULT)
        .map_err(describe)?;
    for number in 0..FILES_BETWEEN {
        write_file(&mut root, &format!("/between-{number}"), &[])?;
    }
    write_file(&mut root, BROKEN_FILE, &[])?;
    let file = find(&mut root, BROKEN_FILE)?.ok_or("the new file is missing")?.node;
    root.write_at(file, BROKEN_FILE_BYTES - 1, &[1]).map_err(describe)?;
    root.sync().map_err(describe)?;
    drop(root);
    change_partition(image, |partition| {
        flip_byte_of(partition, NAME_IN_BROKEN_DIRECTORY.as_bytes())?;
        // An inode holds the size, which no other file has.
        flip_byte_of(partition, &BROKEN_FILE_BYTES.to_le_bytes())
    })
}

/// Damages the contents of the program that the kernel starts first.
pub fn break_program(image: &Path) -> Result<(), String> {
    let program = read_file(&mut open_root(image, true)?, PROGRAM)?;
    let block = program.get(..BLOCK_SIZE).ok_or("the program is shorter than a block")?;
    change_partition(image, |partition| flip_byte_of(partition, block))
}

/// Puts `code` where the program that the kernel starts first begins. The volume and the file
/// stay valid.
pub fn replace_program_start(image: &Path, code: &[u8]) -> Result<(), String> {
    let start = program_start(&read_file(&mut open_root(image, true)?, PROGRAM)?)?;
    change_program(image, start, code)
}

/// Makes the program something that is no executable. The volume stays valid.
pub fn replace_program_kind(image: &Path) -> Result<(), String> {
    change_program(image, 0, b"text")
}

pub fn remove_program(image: &Path) -> Result<(), String> {
    let mut root = open_root(image, false)?;
    let (directory, file) = PROGRAM.rsplit_once('/').ok_or("the program has no directory")?;
    let directory = find(&mut root, directory)?.ok_or("the directory is missing")?.node;
    root.remove(directory, name(file)?)
        .and_then(|_| root.sync())
        .map_err(|error| format!("cannot remove {PROGRAM}: {error}"))
}

/// A copy of the first program that begins with `code`.
pub fn program_with(image: &Path, code: &[u8]) -> Result<Vec<u8>, String> {
    let mut program = read_file(&mut open_root(image, true)?, PROGRAM)?;
    let start = program_start(&program)?;
    program[start..start + code.len()].copy_from_slice(code);
    Ok(program)
}

/// Where the first instruction is in the file.
fn program_start(program: &[u8]) -> Result<usize, String> {
    let elf = elf::Image::parse(program, IMAGE_START..IMAGE_END)
        .map_err(|error| format!("{PROGRAM}: {error}"))?;
    let start = elf
        .segments()
        .iter()
        .find_map(|segment| {
            let instruction = elf.entry.checked_sub(segment.virtual_address)?;
            let first = segment.data.get(instruction as usize..)?.as_ptr();
            Some(first.addr() - program.as_ptr().addr())
        })
        .ok_or("the program has no code at its entry point")?;
    Ok(start)
}

fn change_program(image: &Path, start: usize, bytes: &[u8]) -> Result<(), String> {
    let mut root = open_root(image, false)?;
    let file = find(&mut root, PROGRAM)?.ok_or("the program is missing")?.node;
    root.write_at(file, start as u64, bytes)
        .and_then(|_| root.sync())
        .map_err(|error| format!("cannot change {PROGRAM}: {error}"))
}

pub fn erase_superblocks(image: &Path) -> Result<(), String> {
    /// Mirrored in the format of the volume.
    const SUPERBLOCKS: [usize; 2] = [0, 256];
    change_partition(image, |partition| {
        for block in SUPERBLOCKS {
            partition[block * BLOCK_SIZE..][..BLOCK_SIZE].fill(0);
        }
        Ok(())
    })
}

/// Changes the only place that holds `marker`.
fn flip_byte_of(partition: &mut [u8], marker: &[u8]) -> Result<(), String> {
    let places: Vec<usize> = partition
        .windows(marker.len())
        .enumerate()
        .filter(|(_, window)| *window == marker)
        .map(|(place, _)| place)
        .collect();
    let [place] = places[..] else {
        return Err(format!("the volume has what to damage {} times", places.len()));
    };
    partition[place] ^= 1;
    Ok(())
}

fn change_partition(
    image: &Path,
    change: impl FnOnce(&mut [u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut partition = read_partition(image)?;
    change(&mut partition)?;
    OpenOptions::new()
        .write(true)
        .open(image)
        .and_then(|file| file.write_all_at(&partition, PARTITION_START))
        .map_err(|error| format!("cannot write {}: {error}", image.display()))
}

/// The bytes of the root partition.
pub fn read_partition(image: &Path) -> Result<Vec<u8>, String> {
    let mut partition = vec![0; ROOT_BLOCKS as usize * diskimage::BLOCK_SIZE];
    File::open(image)
        .and_then(|file| file.read_exact_at(&mut partition, PARTITION_START))
        .map_err(|error| format!("cannot read {}: {error}", image.display()))?;
    Ok(partition)
}
