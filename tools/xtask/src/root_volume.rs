//! The MarrowFS volume in the root partition of a disk image.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use abi::{Mode, SYSTEM_USER};
use diskimage::gpt::{self, Guid, ReadSectors};
use marrowfs::{
    Attributes, BlockDevice, Kind, Name, NodeId, Options, Volume, VolumeId, WRITE_BYTES,
};
use usertests::first_version;

const SECTOR_SIZE: usize = diskimage::BLOCK_SIZE;
const SECTORS_PER_BLOCK: u64 = (marrowfs::BLOCK_SIZE / SECTOR_SIZE) as u64;
/// Fixed, so the same programs always give the same image.
const VOLUME_ID: VolumeId = VolumeId(*b"MarrowOS Root v1");
const PROGRAM_DIRECTORY: &str = "bin";
const SYSTEM_DIRECTORY: &str = "system";
const HOME_DIRECTORY: &str = "home";
/// In [`SYSTEM_DIRECTORY`]. Tells `init` what to start.
const STARTUP_FILE: &str = "startup";
const STARTUP_SHELL: &[u8] = b"shell\n";
/// Programs that run as the system for whoever starts them.
const PROGRAMS_THAT_RUN_AS_OWNER: [&str; 2] = ["admin", "user"];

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

/// Puts a volume in the first version of the format in the place of the root volume.
pub fn replace_by_first_version(image: &Path) -> Result<(), String> {
    let mut partition = open_partition(image, false)?;
    let mut bytes = vec![0; first_version::VOLUME_BLOCKS * marrowfs::BLOCK_SIZE];
    first_version::for_each_block(|block, contents| {
        bytes[block * marrowfs::BLOCK_SIZE..][..contents.len()].copy_from_slice(contents);
    });
    partition.write(0, &bytes).map_err(|error| error.to_string())
}

/// Makes the image like a disk that an older system has used and that has just got the programs of
/// this one.
pub fn downgrade(image: &Path) -> Result<(), String> {
    let programs = read_programs(&mut open_root(image, true)?)?;
    replace_by_first_version(image)?;
    replace_programs(open_root(image, false)?, &programs)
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
    let bin = make_directories(&mut volume)?;
    add_programs(&mut volume, bin, programs)?;
    finish(volume)
}

/// Replaces all files in `/bin` of `disk` by those of `image`. What isn't a file stays.
pub fn update_programs(image: &Path, disk: &Path) -> Result<(), String> {
    let programs = read_programs(&mut open_root(image, true)?)?;
    replace_programs(open_root(disk, false)?, &programs)
}

fn replace_programs(mut volume: RootVolume, programs: &[(String, Vec<u8>)]) -> Result<(), String> {
    if let Some(damage) = volume.damage() {
        return Err(damage.to_string());
    }
    let bin = make_directories(&mut volume)?;
    for file in files_in(&mut volume, bin)? {
        volume.remove(bin, name(&file)?).map_err(|error| format!("/bin/{file}: {error}"))?;
    }
    add_programs(&mut volume, bin, programs)?;
    finish(volume)
}

/// Lets `init` start a shell as the system instead of what it starts for users.
pub fn start_shell(disk: &Path) -> Result<(), String> {
    let mut volume = open_root(disk, false)?;
    let system = make_directory(&mut volume, SYSTEM_DIRECTORY)?;
    volume
        .create(system, name(STARTUP_FILE)?, Kind::File, Attributes::DEFAULT)
        .and_then(|node| volume.write_at(node, 0, STARTUP_SHELL))
        .map_err(|error| format!("/{SYSTEM_DIRECTORY}/{STARTUP_FILE}: {error}"))?;
    finish(volume)
}

/// Makes the directories that every volume has, and returns `/bin`.
fn make_directories(volume: &mut RootVolume) -> Result<NodeId, String> {
    make_directory(volume, SYSTEM_DIRECTORY)?;
    make_directory(volume, HOME_DIRECTORY)?;
    make_directory(volume, PROGRAM_DIRECTORY)
}

/// Makes a directory that only the system can change, or takes back what others got if it is there.
fn make_directory(volume: &mut RootVolume, directory: &str) -> Result<NodeId, String> {
    let entry = name(directory)?;
    let result = match volume.lookup(RootVolume::ROOT, entry) {
        Ok(status) => volume.set_attributes(status.node, Attributes::DEFAULT).map(|()| status.node),
        Err(marrowfs::Error::NotFound) => {
            volume.create(RootVolume::ROOT, entry, Kind::Directory, Attributes::DEFAULT)
        }
        Err(error) => Err(error),
    };
    result.map_err(|error| format!("/{directory}: {error}"))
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
        let runs_as_owner = PROGRAMS_THAT_RUN_AS_OWNER.contains(&file.as_str());
        let mode =
            if runs_as_owner { Mode::PROGRAM.with(Mode::RUNS_AS_OWNER) } else { Mode::PROGRAM };
        let attributes = Attributes { owner: SYSTEM_USER, mode: mode.bits() as u16 };
        let result = volume.create(bin, name(file)?, Kind::File, attributes).and_then(|node| {
            for (index, piece) in contents.chunks(WRITE_BYTES).enumerate() {
                volume.write_at(node, (index * WRITE_BYTES) as u64, piece)?;
            }
            Ok(())
        });
        result.map_err(|error| format!("/bin/{file}: {error}"))?;
    }
    Ok(())
}
