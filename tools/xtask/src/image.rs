//! Builds the bootable disk image: a GPT disk with one EFI system partition.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use diskimage::fat32::{self, Node, VolumeOptions};
use diskimage::gpt::{self, Guid, Partition};
use diskimage::{BLOCK_SIZE, BlockDevice, NameError, VolumeLabel};

/// Fixed identifiers, so the same loader and kernel always give the same image.
const DISK_GUID: Guid = Guid::new(0xb928_5c6c_b433_49e0_9f9b_ca78_59cf_0f5f);
const ESP_GUID: Guid = Guid::new(0x6f70_7dad_f134_497f_8e07_ae31_5a48_8da5);
const VOLUME_ID: u32 = 0x4d52_4f57;
const VOLUME_LABEL: &str = "MARROWOS";
const PARTITION_NAME: &str = "MarrowOS ESP";

const ESP_FIRST_BLOCK: u64 = gpt::ALIGNMENT_BLOCKS;
/// 64 MiB. FAT32 with 512-byte clusters needs at least 33 MiB.
const ESP_BLOCKS: u64 = 64 * 1024 * 1024 / BLOCK_SIZE as u64;
/// The backup partition table gets a whole alignment unit, so the image is a round size.
const DISK_BLOCKS: u64 = ESP_FIRST_BLOCK + ESP_BLOCKS + gpt::ALIGNMENT_BLOCKS;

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

pub fn build(loader: &Path, kernel: &Path, out: &Path) -> Result<(), String> {
    let loader = read(loader)?;
    let kernel = read(kernel)?;
    if let Some(directory) = out.parent() {
        fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    }
    // A failed build must not leave something that looks like a finished image.
    let mut partial = out.as_os_str().to_owned();
    partial.push(".partial");
    let partial = Path::new(&partial);
    write_disk(partial, &loader, &kernel)
        .map_err(|error| format!("cannot write {}: {error}", partial.display()))?;
    fs::rename(partial, out).map_err(|error| format!("cannot write {}: {error}", out.display()))
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn write_disk(path: &Path, loader: &[u8], kernel: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|error| error.to_string())?;
    file.set_len(DISK_BLOCKS * BLOCK_SIZE as u64).map_err(|error| error.to_string())?;
    let mut device = FileDevice { file, block_count: DISK_BLOCKS };
    let partition = Partition {
        type_guid: Guid::EFI_SYSTEM_PARTITION,
        unique_guid: ESP_GUID,
        first_block: ESP_FIRST_BLOCK,
        last_block: ESP_FIRST_BLOCK + ESP_BLOCKS - 1,
        name: PARTITION_NAME,
    };
    gpt::write(&mut device, DISK_GUID, &[partition]).map_err(|error| error.to_string())?;
    write_esp(&mut device, loader, kernel)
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
