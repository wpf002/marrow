//! Builds the bootable disk image: a GPT disk with an EFI system partition and a root volume.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use diskimage::fat32::{self, Node, VolumeOptions};
use diskimage::gpt::{self, Guid, Partition};
use diskimage::{BLOCK_SIZE, BlockDevice, NameError, VolumeLabel};

use crate::root_volume;

/// Fixed identifiers, so the same loader and kernel always give the same image.
const DISK_GUID: Guid = Guid::new(0xb928_5c6c_b433_49e0_9f9b_ca78_59cf_0f5f);
const ESP_GUID: Guid = Guid::new(0x6f70_7dad_f134_497f_8e07_ae31_5a48_8da5);
const ROOT_GUID: Guid = Guid::new(0x5a1e_93c4_08d7_4b62_a3f5_1c7b_e04d_2966);
const VOLUME_ID: u32 = 0x4d52_4f57;
const VOLUME_LABEL: &str = "MARROWOS";
const ESP_NAME: &str = "MarrowOS ESP";
const ROOT_NAME: &str = "MarrowOS Root";

pub const ESP_FIRST_BLOCK: u64 = gpt::ALIGNMENT_BLOCKS;
/// 64 MiB. FAT32 with 512-byte clusters needs at least 33 MiB.
pub const ESP_BLOCKS: u64 = 64 * 1024 * 1024 / BLOCK_SIZE as u64;
pub const ROOT_FIRST_BLOCK: u64 = ESP_FIRST_BLOCK + ESP_BLOCKS;
/// 64 MiB.
pub const ROOT_BLOCKS: u64 = 64 * 1024 * 1024 / BLOCK_SIZE as u64;
/// The backup partition table gets a whole alignment unit, so the image is a round size.
const DISK_BLOCKS: u64 = ROOT_FIRST_BLOCK + ROOT_BLOCKS + gpt::ALIGNMENT_BLOCKS;

struct FileDevice {
    file: File,
    block_count: u64,
}

impl BlockDevice for FileDevice {
    type Error = io::Error;

    fn block_count(&self) -> u64 {
        self.block_count
    }

    fn write_blocks(&mut self, first_block: u64, data: &[u8]) -> io::Result<()> {
        self.file.write_all_at(data, first_block * BLOCK_SIZE as u64)
    }
}

pub fn build(loader: &Path, kernel: &Path, programs: &[PathBuf], out: &Path) -> Result<(), String> {
    let loader = read(loader)?;
    let kernel = read(kernel)?;
    let programs: Vec<(String, Vec<u8>)> = programs
        .iter()
        .map(|path| Ok((file_name(path)?, read(path)?)))
        .collect::<Result<_, String>>()?;
    if let Some(directory) = out.parent() {
        fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    }
    replace(out, |partial| write_disk(partial, &loader, &kernel, &programs))
}

/// Lets `write` make a file beside `out` and then puts it in the place of `out`, so a failure
/// never leaves something that looks finished.
pub fn replace(out: &Path, write: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let mut partial = out.as_os_str().to_owned();
    partial.push(".partial");
    let partial = Path::new(&partial);
    if let Err(error) = write(partial) {
        let error = format!("cannot write {}: {error}", partial.display());
        return Err(match fs::remove_file(partial) {
            Err(removal) if removal.kind() != io::ErrorKind::NotFound => {
                format!("{error}\ncannot remove {}: {removal}", partial.display())
            }
            _ => error,
        });
    }
    fs::rename(partial, out).map_err(|error| format!("cannot write {}: {error}", out.display()))
}

fn file_name(path: &Path) -> Result<String, String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("{} has no UTF-8 file name", path.display()))
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn write_disk(
    path: &Path,
    loader: &[u8],
    kernel: &[u8],
    programs: &[(String, Vec<u8>)],
) -> Result<(), String> {
    let file = File::create(path).map_err(|error| error.to_string())?;
    file.set_len(DISK_BLOCKS * BLOCK_SIZE as u64).map_err(|error| error.to_string())?;
    let mut device = FileDevice { file, block_count: DISK_BLOCKS };
    let esp = Partition {
        type_guid: Guid::EFI_SYSTEM_PARTITION,
        unique_guid: ESP_GUID,
        first_block: ESP_FIRST_BLOCK,
        last_block: ROOT_FIRST_BLOCK - 1,
        name: ESP_NAME,
    };
    let root = Partition {
        type_guid: Guid::MARROWFS_PARTITION,
        unique_guid: ROOT_GUID,
        first_block: ROOT_FIRST_BLOCK,
        last_block: ROOT_FIRST_BLOCK + ROOT_BLOCKS - 1,
        name: ROOT_NAME,
    };
    gpt::write(&mut device, DISK_GUID, &[esp, root]).map_err(|error| error.to_string())?;
    write_esp(&mut device, loader, kernel)?;
    root_volume::create(path, programs)
}

fn write_esp(device: &mut FileDevice, loader: &[u8], kernel: &[u8]) -> Result<(), String> {
    let describe = |error: NameError| error.to_string();
    let boot = [Node::file("BOOTX64.EFI", loader).map_err(describe)?];
    let efi = [Node::directory("BOOT", &boot).map_err(describe)?];
    let marrow = [Node::file("kernel.elf", kernel).map_err(describe)?];
    let root = [
        Node::directory("EFI", &efi).map_err(describe)?,
        Node::directory("marrow", &marrow).map_err(describe)?,
    ];
    let options = VolumeOptions {
        first_block: ESP_FIRST_BLOCK,
        block_count: ESP_BLOCKS,
        volume_id: VOLUME_ID,
        label: VolumeLabel::new(VOLUME_LABEL).map_err(describe)?,
    };
    fat32::format(device, &options, &root).map_err(|error| error.to_string())
}
