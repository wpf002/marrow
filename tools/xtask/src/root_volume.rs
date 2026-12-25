//! The MarrowFS volume in the root partition of a disk image.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use diskimage::gpt::{self, Guid, ReadSectors};
use marrowfs::{BlockDevice, Kind, Name, NodeId, Options, Volume, VolumeId, WRITE_BYTES};

const SECTOR_SIZE: usize = diskimage::BLOCK_SIZE;
const SECTORS_PER_BLOCK: u64 = (marrowfs::BLOCK_SIZE / SECTOR_SIZE) as u64;
/// Fixed, so the same programs always give the same image.
const VOLUME_ID: VolumeId = VolumeId(*b"MarrowOS Root v1");
const PROGRAM_DIRECTORY: &str = "bin";

type RootVolume = Volume<PartitionFile>;

/// `io::Error` can't be copied, which the volume needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileError(io::ErrorKind);

impl fmt::Display for FileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        Self(error.kind())
    }
}

/// A partition in an image file.
pub struct PartitionFile {
    file: File,
    first_byte: u64,
    block_count: u64,
}

impl PartitionFile {
    fn offset(&self, block: u64) -> u64 {
        self.first_byte + block * marrowfs::BLOCK_SIZE as u64
    }
}

impl BlockDevice for PartitionFile {
    type Error = FileError;

    fn block_count(&self) -> u64 {
        self.block_count
    }

    fn read(&mut self, first_block: u64, buffer: &mut [u8]) -> Result<(), FileError> {
        Ok(self.file.read_exact_at(buffer, self.offset(first_block))?)
    }

    fn write(&mut self, first_block: u64, data: &[u8]) -> Result<(), FileError> {
        Ok(self.file.write_all_at(data, self.offset(first_block))?)
    }

    fn flush(&mut self) -> Result<(), FileError> {
        Ok(self.file.sync_data()?)
    }
}

struct Sectors<'a> {
    file: &'a File,
    count: u64,
}

impl ReadSectors for Sectors<'_> {
    type Error = io::Error;

    fn sector_size(&self) -> usize {
        SECTOR_SIZE
    }

    fn sector_count(&self) -> u64 {
        self.count
    }

    fn read_sector(&mut self, sector: u64, buffer: &mut [u8]) -> io::Result<()> {
        self.file.read_exact_at(buffer, sector * SECTOR_SIZE as u64)
    }
}

fn open_partition(image: &Path, is_read_only: bool) -> Result<PartitionFile, String> {
    let describe = |error: io::Error| error.to_string();
    let file = OpenOptions::new().read(true).write(!is_read_only).open(image).map_err(describe)?;
    let count = file.metadata().map_err(describe)?.len() / SECTOR_SIZE as u64;
    let mut sectors = Sectors { file: &file, count };
    let mut buffer = [0; SECTOR_SIZE];
    let partition = gpt::find_partition(&mut sectors, Guid::MARROWFS_PARTITION, &mut buffer)
        .map_err(|error| error.to_string())?
        .ok_or("it has no root partition")?;
    Ok(PartitionFile {
        file,
        first_byte: partition.first_sector * SECTOR_SIZE as u64,
        block_count: partition.sector_count / SECTORS_PER_BLOCK,
    })
}

/// Mounts the root volume of a disk image. It can be damaged, which `damage` tells.
pub fn open_root(image: &Path, is_read_only: bool) -> Result<RootVolume, String> {
    open_partition(image, is_read_only)
        .and_then(|partition| {
            let options = Options { is_read_only, ..Options::default() };
            Volume::mount(partition, options).map_err(|error| error.to_string())
        })
        .map_err(|error| format!("cannot open the root volume of {}: {error}", image.display()))
}

/// Makes the root volume of a new image, with `/bin/<name>` for each program.
pub fn create(image: &Path, programs: &[(String, Vec<u8>)]) -> Result<(), String> {
    let mut partition = open_partition(image, false)?;
    marrowfs::format(&mut partition, VOLUME_ID).map_err(|error| error.to_string())?;
    let mut volume = open_root(image, false)?;
    let bin = volume
        .create(RootVolume::ROOT, name(PROGRAM_DIRECTORY)?, Kind::Directory)
        .map_err(|error| error.to_string())?;
    add_programs(&mut volume, bin, programs)?;
    finish(volume)
}

/// Replaces all files in `/bin` of `disk` by those of `image`. What isn't a file stays.
pub fn update_programs(image: &Path, disk: &Path) -> Result<(), String> {
    let programs = read_programs(&mut open_root(image, true)?)?;
    let mut volume = open_root(disk, false)?;
    if let Some(damage) = volume.damage() {
        return Err(damage.to_string());
    }
    let directory = name(PROGRAM_DIRECTORY)?;
    let bin = match volume.lookup(RootVolume::ROOT, directory) {
        Ok(status) => status.node,
        Err(marrowfs::Error::NotFound) => volume
            .create(RootVolume::ROOT, directory, Kind::Directory)
            .map_err(|error| error.to_string())?,
        Err(error) => return Err(error.to_string()),
    };
    for file in files_in(&mut volume, bin)? {
        volume.remove(bin, name(&file)?).map_err(|error| format!("/bin/{file}: {error}"))?;
    }
    add_programs(&mut volume, bin, &programs)?;
    finish(volume)
}

/// Commits and checks everything, so a volume that was made or changed here is known to be right.
fn finish(mut volume: RootVolume) -> Result<(), String> {
    volume.sync().map_err(|error| error.to_string())?;
    volume.check().map(|_| ()).map_err(|error| error.to_string())
}

fn name(text: &str) -> Result<Name<'_>, String> {
    Name::new(text).map_err(|error| format!("{text:?}: {error}"))
}

fn files_in(volume: &mut RootVolume, directory: NodeId) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    let mut cursor = 0;
    while let Some((entry, next)) =
        volume.read_directory(directory, cursor).map_err(|error| error.to_string())?
    {
        if entry.kind == Kind::File {
            files.push(entry.name().to_owned());
        }
        cursor = next;
    }
    Ok(files)
}

fn read_programs(volume: &mut RootVolume) -> Result<Vec<(String, Vec<u8>)>, String> {
    let bin = volume
        .lookup(RootVolume::ROOT, name(PROGRAM_DIRECTORY)?)
        .map_err(|error| format!("/bin of the image: {error}"))?
        .node;
    let mut programs = Vec::new();
    for file in files_in(volume, bin)? {
        let contents = volume
            .lookup(bin, name(&file)?)
            .and_then(|status| {
                let mut contents = vec![0; status.size as usize];
                volume.read_at(status.node, 0, &mut contents)?;
                Ok(contents)
            })
            .map_err(|error| format!("/bin/{file} of the image: {error}"))?;
        programs.push((file, contents));
    }
    Ok(programs)
}

fn add_programs(
    volume: &mut RootVolume,
    bin: NodeId,
    programs: &[(String, Vec<u8>)],
) -> Result<(), String> {
    for (file, contents) in programs {
        let result = volume.create(bin, name(file)?, Kind::File).and_then(|node| {
            for (index, piece) in contents.chunks(WRITE_BYTES).enumerate() {
                volume.write_at(node, (index * WRITE_BYTES) as u64, piece)?;
            }
            Ok(())
        });
        result.map_err(|error| format!("/bin/{file}: {error}"))?;
    }
    Ok(())
}
