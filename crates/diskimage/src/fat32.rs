//! Creates a FAT32 volume together with all of its contents.
//!
//! Clusters are handed out in the order the tree is walked, so every file and directory is
//! contiguous and the allocation table can be written front to back.

use crate::name::NAME_LENGTH;
use crate::{
    BLOCK_SIZE, Block, BlockDevice, Error, FormatError, NameError, ShortName, VolumeLabel, put,
};

/// Fewer clusters than this and drivers treat the volume as FAT16.
pub const MINIMUM_CLUSTERS: u32 = 65525;
/// Directories below the root. Bounds the recursion.
pub const MAXIMUM_DEPTH: usize = 16;

const RESERVED_SECTORS: u32 = 32;
const FAT_COUNT: usize = 2;
const FSINFO_SECTOR: u64 = 1;
const BACKUP_BOOT_SECTOR: u64 = 6;
/// Boot sector, FSInfo and a third sector that only carries a signature.
const BOOT_REGION_SECTORS: usize = 3;
const SIGNATURE_OFFSET: usize = 510;
const SIGNATURE: [u8; 2] = [0x55, 0xaa];

const FIRST_CLUSTER: u32 = 2;
const FAT_ENTRY_SIZE: u32 = 4;
const FAT_ENTRIES_PER_SECTOR: u32 = BLOCK_SIZE as u32 / FAT_ENTRY_SIZE;
const END_OF_CHAIN: u32 = 0x0fff_ffff;
const MEDIA_FIXED_DISK: u8 = 0xf8;
const FAT_MEDIA_ENTRY: u32 = 0x0fff_ff00 | MEDIA_FIXED_DISK as u32;

const DIRECTORY_ENTRY_SIZE: usize = 32;
const MAXIMUM_DIRECTORY_ENTRIES: usize = 65536;
const ATTRIBUTE_VOLUME_LABEL: u8 = 0x08;
const ATTRIBUTE_DIRECTORY: u8 = 0x10;
const ATTRIBUTE_ARCHIVE: u8 = 0x20;
/// 1980-01-01. Zero is not a valid FAT date, and a fixed one keeps images reproducible.
const FIXED_DATE: u16 = 0x0021;
const DOT_NAME: [u8; NAME_LENGTH] = *b".          ";
const DOT_DOT_NAME: [u8; NAME_LENGTH] = *b"..         ";

/// Largest volume in sectors for each cluster size, from Microsoft's FAT specification.
const CLUSTER_SIZES: [(u32, u32); 4] =
    [(532_480, 1), (16_777_216, 8), (33_554_432, 16), (67_108_864, 32)];
const LARGEST_SECTORS_PER_CLUSTER: u32 = 64;

#[derive(Clone, Copy, Debug)]
pub struct VolumeOptions {
    /// Where the partition starts on the device.
    pub first_block: u64,
    pub block_count: u64,
    pub volume_id: u32,
    pub label: VolumeLabel,
}

#[derive(Clone, Copy, Debug)]
pub struct Node<'a> {
    name: ShortName,
    contents: Contents<'a>,
}

#[derive(Clone, Copy, Debug)]
enum Contents<'a> {
    File(&'a [u8]),
    Directory(&'a [Node<'a>]),
}

impl<'a> Node<'a> {
    pub fn file(name: &str, bytes: &'a [u8]) -> Result<Self, NameError> {
        Ok(Self { name: ShortName::new(name)?, contents: Contents::File(bytes) })
    }

    pub fn directory(name: &str, children: &'a [Node<'a>]) -> Result<Self, NameError> {
        Ok(Self { name: ShortName::new(name)?, contents: Contents::Directory(children) })
    }
}

/// Formats the volume and writes `root` as the contents of its root directory. Nothing is written
/// if the options or the contents are invalid.
pub fn format<D: BlockDevice>(
    device: &mut D,
    options: &VolumeOptions,
    root: &[Node<'_>],
) -> Result<(), Error<D::Error>> {
    let hidden_sectors = u32::try_from(options.first_block)
        .map_err(|_| FormatError::FirstBlockTooLarge { first_block: options.first_block })?;
    let volume_end = options.first_block.checked_add(options.block_count);
    if volume_end.is_none_or(|end| end > device.block_count()) {
        return Err(FormatError::VolumeOutsideDevice.into());
    }
    let geometry = Geometry::for_volume(options.block_count)?;
    validate_tree(root, 0)?;
    let needed = geometry.tree_clusters(root);
    let used_clusters = u32::try_from(needed)
        .ok()
        .filter(|&clusters| clusters <= geometry.cluster_count)
        .ok_or(FormatError::ContentsTooLarge { needed, available: geometry.cluster_count })?;

    let mut writer = VolumeWriter {
        device,
        first_block: options.first_block,
        geometry,
        label: options.label,
        fats: core::array::from_fn(|index| SectorStream::new(geometry.fat_sector(index))),
    };
    writer.write_boot_region(options.volume_id, hidden_sectors, used_clusters)?;
    writer.push_fat_entry(FAT_MEDIA_ENTRY)?;
    writer.push_fat_entry(END_OF_CHAIN)?;
    writer.write_directory(FIRST_CLUSTER, None, root)?;
    writer.finish_fats()
}

fn validate_tree(children: &[Node<'_>], depth: usize) -> Result<(), FormatError> {
    if depth > MAXIMUM_DEPTH {
        return Err(FormatError::DirectoriesTooDeep { maximum: MAXIMUM_DEPTH });
    }
    let entries = children.len() + special_entries(depth == 0);
    if entries > MAXIMUM_DIRECTORY_ENTRIES {
        return Err(FormatError::DirectoryTooLarge { entries });
    }
    for (index, child) in children.iter().enumerate() {
        if children[..index].iter().any(|earlier| earlier.name == child.name) {
            return Err(FormatError::DuplicateName);
        }
        match child.contents {
            Contents::File(bytes) => {
                file_size(bytes)?;
            }
            Contents::Directory(grandchildren) => validate_tree(grandchildren, depth + 1)?,
        }
    }
    Ok(())
}

fn file_size(bytes: &[u8]) -> Result<u32, FormatError> {
    u32::try_from(bytes.len()).map_err(|_| FormatError::FileTooLarge { bytes: bytes.len() as u64 })
}

/// The root starts with the volume label, every other directory with `.` and `..`.
const fn special_entries(is_root: bool) -> usize {
    if is_root { 1 } else { 2 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geometry {
    total_sectors: u32,
    sectors_per_cluster: u32,
    sectors_per_fat: u32,
    cluster_count: u32,
}

impl Geometry {
    fn for_volume(blocks: u64) -> Result<Self, FormatError> {
        let total_sectors =
            u32::try_from(blocks).map_err(|_| FormatError::VolumeTooLarge { blocks })?;
        let sectors_per_cluster = CLUSTER_SIZES
            .iter()
            .find(|&&(largest_volume, _)| total_sectors <= largest_volume)
            .map_or(LARGEST_SECTORS_PER_CLUSTER, |&(_, sectors)| sectors);

        // Smallest table for which every cluster left after both tables has an entry.
        let shared_sectors = total_sectors.saturating_sub(RESERVED_SECTORS);
        let sectors_per_fat = (u64::from(shared_sectors)
            + u64::from(FIRST_CLUSTER * sectors_per_cluster))
        .div_ceil(u64::from(FAT_ENTRIES_PER_SECTOR * sectors_per_cluster + FAT_COUNT as u32))
            as u32;
        let data_sectors = shared_sectors.saturating_sub(FAT_COUNT as u32 * sectors_per_fat);
        let cluster_count = data_sectors / sectors_per_cluster;
        if cluster_count < MINIMUM_CLUSTERS {
            return Err(FormatError::TooFewClusters {
                clusters: cluster_count,
                minimum: MINIMUM_CLUSTERS,
            });
        }
        Ok(Self { total_sectors, sectors_per_cluster, sectors_per_fat, cluster_count })
    }

    fn fat_sector(&self, index: usize) -> u64 {
        u64::from(RESERVED_SECTORS) + index as u64 * u64::from(self.sectors_per_fat)
    }

    fn cluster_sector(&self, cluster: u32) -> u64 {
        self.fat_sector(FAT_COUNT)
            + u64::from(cluster - FIRST_CLUSTER) * u64::from(self.sectors_per_cluster)
    }

    fn clusters_for(&self, bytes: usize) -> u64 {
        (bytes as u64).div_ceil(u64::from(self.sectors_per_cluster) * BLOCK_SIZE as u64)
    }

    fn directory_clusters(&self, children: &[Node<'_>], is_root: bool) -> u64 {
        self.clusters_for((children.len() + special_entries(is_root)) * DIRECTORY_ENTRY_SIZE)
    }

    /// Clusters used by a node and everything below it.
    fn node_clusters(&self, node: &Node<'_>) -> u64 {
        match node.contents {
            Contents::File(bytes) => self.clusters_for(bytes.len()),
            Contents::Directory(children) => {
                self.directory_clusters(children, false) + self.children_clusters(children)
            }
        }
    }

    fn children_clusters(&self, children: &[Node<'_>]) -> u64 {
        children.iter().map(|child| self.node_clusters(child)).sum()
    }

    fn tree_clusters(&self, root: &[Node<'_>]) -> u64 {
        self.directory_clusters(root, true) + self.children_clusters(root)
    }
}

/// Collects small records into sectors. Record sizes must divide the sector size.
struct SectorStream {
    sector: u64,
    buffer: Block,
    used: usize,
}

impl SectorStream {
    const fn new(sector: u64) -> Self {
        Self { sector, buffer: [0; BLOCK_SIZE], used: 0 }
    }

    /// Returns a sector and its position once one is full.
    fn push(&mut self, record: &[u8]) -> Option<(u64, Block)> {
        put(&mut self.buffer, self.used, record);
        self.used += record.len();
        (self.used == BLOCK_SIZE).then(|| self.take())
    }

    /// Returns the current sector padded with zeros and moves to the next one.
    fn take(&mut self) -> (u64, Block) {
        let full = (self.sector, self.buffer);
        *self = Self::new(self.sector + 1);
        full
    }
}

struct VolumeWriter<'d, D> {
    device: &'d mut D,
    first_block: u64,
    geometry: Geometry,
    label: VolumeLabel,
    fats: [SectorStream; FAT_COUNT],
}

impl<D: BlockDevice> VolumeWriter<'_, D> {
    fn write_sectors(&mut self, sector: u64, data: &[u8]) -> Result<(), Error<D::Error>> {
        self.device.write_blocks(self.first_block + sector, data).map_err(Error::Device)
    }

    fn write_boot_region(
        &mut self,
        volume_id: u32,
        hidden_sectors: u32,
        used_clusters: u32,
    ) -> Result<(), Error<D::Error>> {
        let zeros = [0; BLOCK_SIZE];
        for sector in 0..u64::from(RESERVED_SECTORS) {
            self.write_sectors(sector, &zeros)?;
        }
        let mut region = [[0; BLOCK_SIZE]; BOOT_REGION_SECTORS];
        region[0] = boot_sector(&self.geometry, &self.label, volume_id, hidden_sectors);
        region[1] = fsinfo_sector(&self.geometry, used_clusters);
        put(&mut region[2], SIGNATURE_OFFSET, &SIGNATURE);
        for start in [BACKUP_BOOT_SECTOR, 0] {
            self.write_sectors(start, region.as_flattened())?;
        }
        Ok(())
    }

    fn push_fat_entry(&mut self, value: u32) -> Result<(), Error<D::Error>> {
        for index in 0..FAT_COUNT {
            if let Some((sector, block)) = self.fats[index].push(&value.to_le_bytes()) {
                self.write_sectors(sector, &block)?;
            }
        }
        Ok(())
    }

    fn push_chain(&mut self, first_cluster: u32, clusters: u32) -> Result<(), Error<D::Error>> {
        for offset in 1..clusters {
            self.push_fat_entry(first_cluster + offset)?;
        }
        if clusters > 0 {
            self.push_fat_entry(END_OF_CHAIN)?;
        }
        Ok(())
    }

    /// Marks every remaining cluster free.
    fn finish_fats(&mut self) -> Result<(), Error<D::Error>> {
        for index in 0..FAT_COUNT {
            let end = self.geometry.fat_sector(index + 1);
            while self.fats[index].sector < end {
                let (sector, block) = self.fats[index].take();
                self.write_sectors(sector, &block)?;
            }
        }
        Ok(())
    }

    /// Writes a directory at `cluster` and its contents behind it. `parent` is `None` for the root.
    fn write_directory(
        &mut self,
        cluster: u32,
        parent: Option<u32>,
        children: &[Node<'_>],
    ) -> Result<(), Error<D::Error>> {
        let geometry = self.geometry;
        // `format` has checked that the whole tree fits the volume, so cluster numbers fit u32.
        let clusters = geometry.directory_clusters(children, parent.is_none()) as u32;
        self.push_chain(cluster, clusters)?;
        self.write_directory_entries(cluster, clusters, parent, children)?;

        let mut child_cluster = cluster + clusters;
        for child in children {
            match child.contents {
                Contents::File(bytes) => self.write_file(child_cluster, bytes)?,
                Contents::Directory(grandchildren) => {
                    self.write_directory(child_cluster, Some(cluster), grandchildren)?;
                }
            }
            child_cluster += geometry.node_clusters(child) as u32;
        }
        Ok(())
    }

    fn write_directory_entries(
        &mut self,
        cluster: u32,
        clusters: u32,
        parent: Option<u32>,
        children: &[Node<'_>],
    ) -> Result<(), Error<D::Error>> {
        let geometry = self.geometry;
        let mut stream = SectorStream::new(geometry.cluster_sector(cluster));
        if let Some(parent) = parent {
            // `..` holds zero when the parent is the root, whatever cluster the root is in.
            let parent = if parent == FIRST_CLUSTER { 0 } else { parent };
            stream.push(&directory_entry(&DOT_NAME, ATTRIBUTE_DIRECTORY, cluster, 0));
            stream.push(&directory_entry(&DOT_DOT_NAME, ATTRIBUTE_DIRECTORY, parent, 0));
        } else {
            let label = self.label;
            stream.push(&directory_entry(label.bytes(), ATTRIBUTE_VOLUME_LABEL, 0, 0));
        }

        let mut child_cluster = cluster + clusters;
        for child in children {
            let child_clusters = geometry.node_clusters(child) as u32;
            let (attributes, size) = match child.contents {
                Contents::File(bytes) => (ATTRIBUTE_ARCHIVE, file_size(bytes)?),
                Contents::Directory(_) => (ATTRIBUTE_DIRECTORY, 0),
            };
            let first_cluster = if child_clusters == 0 { 0 } else { child_cluster };
            let entry = directory_entry(child.name.bytes(), attributes, first_cluster, size);
            if let Some((sector, block)) = stream.push(&entry) {
                self.write_sectors(sector, &block)?;
            }
            child_cluster += child_clusters;
        }

        let end = geometry.cluster_sector(cluster + clusters);
        while stream.sector < end {
            let (sector, block) = stream.take();
            self.write_sectors(sector, &block)?;
        }
        Ok(())
    }

    fn write_file(&mut self, cluster: u32, bytes: &[u8]) -> Result<(), Error<D::Error>> {
        let clusters = self.geometry.clusters_for(bytes.len()) as u32;
        self.push_chain(cluster, clusters)?;
        let sector = self.geometry.cluster_sector(cluster);
        let (whole_sectors, tail) = bytes.split_at(bytes.len() - bytes.len() % BLOCK_SIZE);
        if !whole_sectors.is_empty() {
            self.write_sectors(sector, whole_sectors)?;
        }
        if !tail.is_empty() {
            let mut last_sector = [0; BLOCK_SIZE];
            put(&mut last_sector, 0, tail);
            let offset = (whole_sectors.len() / BLOCK_SIZE) as u64;
            self.write_sectors(sector + offset, &last_sector)?;
        }
        Ok(())
    }
}

fn boot_sector(
    geometry: &Geometry,
    label: &VolumeLabel,
    volume_id: u32,
    hidden_sectors: u32,
) -> Block {
    const JUMP_TO_BOOT_CODE: [u8; 3] = [0xeb, 0x58, 0x90];
    /// `hlt; jmp` back to it. Legacy BIOS boot is not supported.
    const BOOT_CODE: [u8; 3] = [0xf4, 0xeb, 0xfd];
    /// Conventional CHS translation. Nothing uses it on LBA disks, but some checkers want non-zero.
    const SECTORS_PER_TRACK: u16 = 63;
    const HEADS: u16 = 255;
    const BIOS_DRIVE: u8 = 0x80;
    const EXTENDED_SIGNATURE: u8 = 0x29;

    let mut block = [0; BLOCK_SIZE];
    put(&mut block, 0, &JUMP_TO_BOOT_CODE);
    put(&mut block, 3, b"MARROWOS");
    put(&mut block, 11, &(BLOCK_SIZE as u16).to_le_bytes());
    block[13] = geometry.sectors_per_cluster as u8;
    put(&mut block, 14, &(RESERVED_SECTORS as u16).to_le_bytes());
    block[16] = FAT_COUNT as u8;
    block[21] = MEDIA_FIXED_DISK;
    put(&mut block, 24, &SECTORS_PER_TRACK.to_le_bytes());
    put(&mut block, 26, &HEADS.to_le_bytes());
    put(&mut block, 28, &hidden_sectors.to_le_bytes());
    put(&mut block, 32, &geometry.total_sectors.to_le_bytes());
    put(&mut block, 36, &geometry.sectors_per_fat.to_le_bytes());
    put(&mut block, 44, &FIRST_CLUSTER.to_le_bytes());
    put(&mut block, 48, &(FSINFO_SECTOR as u16).to_le_bytes());
    put(&mut block, 50, &(BACKUP_BOOT_SECTOR as u16).to_le_bytes());
    block[64] = BIOS_DRIVE;
    block[66] = EXTENDED_SIGNATURE;
    put(&mut block, 67, &volume_id.to_le_bytes());
    put(&mut block, 71, label.bytes());
    put(&mut block, 82, b"FAT32   ");
    put(&mut block, 90, &BOOT_CODE);
    put(&mut block, SIGNATURE_OFFSET, &SIGNATURE);
    block
}

fn fsinfo_sector(geometry: &Geometry, used_clusters: u32) -> Block {
    const UNKNOWN_CLUSTER: u32 = u32::MAX;
    let free_clusters = geometry.cluster_count - used_clusters;
    let next_free =
        if free_clusters == 0 { UNKNOWN_CLUSTER } else { FIRST_CLUSTER + used_clusters };
    let mut block = [0; BLOCK_SIZE];
    put(&mut block, 0, b"RRaA");
    put(&mut block, 484, b"rrAa");
    put(&mut block, 488, &free_clusters.to_le_bytes());
    put(&mut block, 492, &next_free.to_le_bytes());
    put(&mut block, SIGNATURE_OFFSET, &SIGNATURE);
    block
}

fn directory_entry(
    name: &[u8; NAME_LENGTH],
    attributes: u8,
    first_cluster: u32,
    size: u32,
) -> [u8; DIRECTORY_ENTRY_SIZE] {
    let cluster = first_cluster.to_le_bytes();
    let date = FIXED_DATE.to_le_bytes();
    let mut entry = [0; DIRECTORY_ENTRY_SIZE];
    entry[..NAME_LENGTH].copy_from_slice(name);
    entry[11] = attributes;
    entry[16..18].copy_from_slice(&date);
    entry[18..20].copy_from_slice(&date);
    entry[20..22].copy_from_slice(&cluster[2..]);
    entry[24..26].copy_from_slice(&date);
    entry[26..28].copy_from_slice(&cluster[..2]);
    entry[28..].copy_from_slice(&size.to_le_bytes());
    entry
}

#[cfg(test)]
mod tests;
