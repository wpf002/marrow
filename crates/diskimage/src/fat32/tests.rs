use super::*;
use crate::test_device::{MemoryDevice, STALE_BYTE, WriteFailed, read_u16, read_u32};

const FIRST_BLOCK: u64 = 100;
const VOLUME_BLOCKS: u64 = 67_000;

fn options() -> VolumeOptions {
    VolumeOptions {
        first_block: FIRST_BLOCK,
        block_count: VOLUME_BLOCKS,
        volume_id: 0x1234_5678,
        label: VolumeLabel::new("MARROW").unwrap(),
    }
}

fn blank_device() -> MemoryDevice {
    MemoryDevice::new(usize::try_from(FIRST_BLOCK + VOLUME_BLOCKS).unwrap() + 10)
}

/// Reads the volume back using only the fields of its boot sector.
struct Reader<'a> {
    volume: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(device: &'a MemoryDevice) -> Self {
        let start = usize::try_from(FIRST_BLOCK).unwrap() * BLOCK_SIZE;
        Self { volume: &device.bytes[start..] }
    }

    fn sector(&self, index: usize) -> &'a [u8] {
        &self.volume[index * BLOCK_SIZE..(index + 1) * BLOCK_SIZE]
    }

    fn fat(&self, index: usize) -> &'a [u8] {
        let start = usize::from(read_u16(self.volume, 14));
        let length = read_u32(self.volume, 36) as usize;
        let first = (start + index * length) * BLOCK_SIZE;
        &self.volume[first..first + length * BLOCK_SIZE]
    }

    fn chain(&self, first_cluster: u32) -> Vec<u8> {
        let data_start =
            usize::from(read_u16(self.volume, 14)) + 2 * read_u32(self.volume, 36) as usize;
        let cluster_sectors = usize::from(self.volume[13]);
        let mut contents = Vec::new();
        let mut cluster = first_cluster;
        while cluster < 0x0fff_fff8 {
            let first = (data_start + (cluster as usize - 2) * cluster_sectors) * BLOCK_SIZE;
            contents.extend(&self.volume[first..first + cluster_sectors * BLOCK_SIZE]);
            cluster = read_u32(self.fat(0), cluster as usize * 4);
            assert_ne!(cluster, 0, "a chain runs into a free cluster");
        }
        contents
    }

    fn find(&self, directory: &[u8], name: &[u8; 11]) -> Vec<u8> {
        directory
            .chunks(32)
            .find(|entry| &entry[..11] == name && entry[11] != ATTRIBUTE_VOLUME_LABEL)
            .unwrap()
            .to_vec()
    }

    fn contents(&self, entry: &[u8]) -> Vec<u8> {
        let cluster = u32::from(read_u16(entry, 20)) << 16 | u32::from(read_u16(entry, 26));
        self.chain(cluster)
    }
}

fn sample_file() -> Vec<u8> {
    (0..100_003_u32).map(|index| (index % 251) as u8).collect()
}

#[test]
fn nested_files_read_back_through_the_cluster_chains() {
    let bytes = sample_file();
    let boot = [Node::file("BOOTX64.EFI", b"loader").unwrap()];
    let efi = [Node::directory("BOOT", &boot).unwrap()];
    let marrow = [Node::file("kernel.elf", &bytes).unwrap()];
    let root = [Node::directory("EFI", &efi).unwrap(), Node::directory("marrow", &marrow).unwrap()];
    let mut device = blank_device();
    format(&mut device, &options(), &root).unwrap();

    let reader = Reader::new(&device);
    let root = reader.chain(2);
    assert_eq!(&root[..12], b"MARROW     \x08");
    let efi = reader.contents(&reader.find(&root, b"EFI        "));
    let boot_entry = reader.find(&efi, b"BOOT       ");
    assert_eq!(boot_entry[11], 0x10);
    let boot = reader.contents(&boot_entry);
    let loader = reader.find(&boot, b"BOOTX64 EFI");
    assert_eq!(read_u32(&loader, 28), 6);
    assert_eq!(&reader.contents(&loader)[..7], b"loader\0");

    let marrow = reader.contents(&reader.find(&root, b"MARROW     "));
    let kernel = reader.contents(&reader.find(&marrow, b"KERNEL  ELF"));
    assert_eq!(&kernel[..bytes.len()], &bytes);
}

#[test]
fn a_file_spanning_many_clusters_keeps_its_bytes_and_size() {
    let bytes = sample_file();
    let directory = [Node::file("kernel.elf", &bytes).unwrap()];
    let root = [Node::directory("SYSTEM", &directory).unwrap()];
    let mut device = blank_device();
    format(&mut device, &options(), &root).unwrap();

    let reader = Reader::new(&device);
    let directory = reader.contents(&reader.find(&reader.chain(2), b"SYSTEM     "));
    let entry = reader.find(&directory, b"KERNEL  ELF");
    assert_eq!(read_u32(&entry, 28), 100_003);
    let contents = reader.contents(&entry);
    assert_eq!(contents.len(), 196 * BLOCK_SIZE);
    assert_eq!(&contents[..bytes.len()], &bytes);
    assert!(contents[bytes.len()..].iter().all(|&byte| byte == 0));
}

#[test]
fn parent_links_use_zero_for_the_root_only() {
    let inner = [Node::directory("INNER", &[]).unwrap()];
    let root = [Node::directory("OUTER", &inner).unwrap()];
    let mut device = blank_device();
    format(&mut device, &options(), &root).unwrap();
    let reader = Reader::new(&device);
    let outer = reader.chain(3);
    let inner = reader.chain(4);
    assert_eq!((&outer[..11], read_u16(&outer, 26)), (&DOT_NAME[..], 3));
    assert_eq!((&outer[32..43], read_u16(&outer, 58)), (&DOT_DOT_NAME[..], 0));
    assert_eq!(read_u16(&inner, 26), 4);
    assert_eq!(read_u16(&inner, 58), 3);
}

#[test]
fn large_directories_span_clusters_and_empty_files_own_none() {
    let names: Vec<String> = (0..40).map(|index| format!("F{index}")).collect();
    let root: Vec<Node<'_>> = names.iter().map(|name| Node::file(name, b"").unwrap()).collect();
    let mut device = blank_device();
    format(&mut device, &options(), &root).unwrap();
    let reader = Reader::new(&device);
    let entries = reader.chain(2);
    assert_eq!(entries.len(), 3 * BLOCK_SIZE);
    assert_eq!(&entries[40 * 32..40 * 32 + 11], b"F39        ");
    assert_eq!(read_u16(&entries, 40 * 32 + 26), 0);
    assert!(entries[41 * 32..].iter().all(|&byte| byte == 0));
}

#[test]
fn both_tables_the_backup_boot_sector_and_the_free_count_agree() {
    let bytes = sample_file();
    let root = [Node::file("DATA", &bytes).unwrap()];
    let mut device = blank_device();
    format(&mut device, &options(), &root).unwrap();
    let reader = Reader::new(&device);
    assert_eq!(reader.fat(0), reader.fat(1));
    assert_eq!(reader.sector(0), reader.sector(6));
    assert_eq!(reader.sector(1), reader.sector(7));
    assert_eq!(read_u32(reader.sector(0), 28), 100);
    assert_eq!(read_u32(reader.sector(0), 67), 0x1234_5678);
    assert_eq!(read_u32(reader.fat(0), 0), 0x0fff_fff8);

    // One cluster for the root directory and 196 for the file.
    let geometry = Geometry::for_volume(VOLUME_BLOCKS).unwrap();
    let free = reader
        .fat(0)
        .chunks(4)
        .skip(2)
        .take(geometry.cluster_count as usize)
        .filter(|entry| read_u32(entry, 0) == 0)
        .count();
    assert_eq!(free, geometry.cluster_count as usize - 197);
    assert_eq!(read_u32(reader.sector(1), 488) as usize, free);
    assert_eq!(read_u32(reader.sector(1), 492), 199);
}

#[test]
fn blocks_outside_the_volume_are_untouched() {
    let mut device = blank_device();
    format(&mut device, &options(), &[]).unwrap();
    let start = usize::try_from(FIRST_BLOCK).unwrap() * BLOCK_SIZE;
    let end = usize::try_from(FIRST_BLOCK + VOLUME_BLOCKS).unwrap() * BLOCK_SIZE;
    let is_stale = |bytes: &[u8]| bytes.iter().all(|&byte| byte == STALE_BYTE);
    assert!(is_stale(&device.bytes[..start]));
    assert!(is_stale(&device.bytes[end..]));
}

#[test]
fn geometry_always_has_a_table_entry_for_every_cluster() {
    // 64 MiB: 32 reserved, 2 * 1009 table and 129022 data sectors; 1009 * 128 >= 129022 + 2.
    assert_eq!(
        Geometry::for_volume(131_072).unwrap(),
        Geometry {
            total_sectors: 131_072,
            sectors_per_cluster: 1,
            sectors_per_fat: 1009,
            cluster_count: 129_022,
        }
    );
    for blocks in [66_600, 532_480, 532_481, 16_777_217, 67_108_865, u32::MAX] {
        let geometry = Geometry::for_volume(u64::from(blocks)).unwrap();
        let entries = u64::from(geometry.sectors_per_fat) * 128;
        assert!(entries >= u64::from(geometry.cluster_count) + 2);
        let end = geometry.cluster_sector(geometry.cluster_count + 2);
        assert!(end <= u64::from(blocks));
    }
}

#[test]
fn volumes_that_would_be_read_as_fat16_are_refused() {
    let smallest = (66_000..67_000).find(|&blocks| Geometry::for_volume(blocks).is_ok()).unwrap();
    let geometry = Geometry::for_volume(smallest).unwrap();
    assert_eq!(geometry.cluster_count, 65_525);
    assert_eq!(
        Geometry::for_volume(smallest - 1),
        Err(FormatError::TooFewClusters { clusters: 65_524, minimum: 65_525 })
    );
    assert!(Geometry::for_volume(0).is_err());
    let blocks = u64::from(u32::MAX) + 1;
    assert_eq!(Geometry::for_volume(blocks), Err(FormatError::VolumeTooLarge { blocks }));
}

fn refusal(options: &VolumeOptions, root: &[Node<'_>]) -> FormatError {
    let mut device = blank_device();
    let Err(Error::Format(error)) = format(&mut device, options, root) else {
        panic!("the volume was accepted");
    };
    assert!(device.bytes.iter().all(|&byte| byte == STALE_BYTE));
    error
}

#[test]
fn invalid_input_is_refused_before_anything_is_written() {
    let outside = VolumeOptions { first_block: FIRST_BLOCK + 11, ..options() };
    assert_eq!(refusal(&outside, &[]), FormatError::VolumeOutsideDevice);

    let duplicates = [Node::file("same", b"").unwrap(), Node::directory("SAME", &[]).unwrap()];
    assert_eq!(refusal(&options(), &duplicates), FormatError::DuplicateName);

    let geometry = Geometry::for_volume(VOLUME_BLOCKS).unwrap();
    let bytes = vec![0; geometry.cluster_count as usize * BLOCK_SIZE];
    let too_large = [Node::file("BIG", &bytes).unwrap()];
    assert_eq!(
        refusal(&options(), &too_large),
        FormatError::ContentsTooLarge {
            needed: u64::from(geometry.cluster_count) + 1,
            available: geometry.cluster_count
        }
    );
}

#[test]
fn a_volume_can_be_filled_completely() {
    let geometry = Geometry::for_volume(VOLUME_BLOCKS).unwrap();
    let bytes = vec![7; (geometry.cluster_count as usize - 1) * BLOCK_SIZE];
    let root = [Node::file("BIG", &bytes).unwrap()];
    let mut device = blank_device();
    format(&mut device, &options(), &root).unwrap();
    let reader = Reader::new(&device);
    assert_eq!(reader.chain(3), bytes);
    assert_eq!(read_u32(reader.sector(1), 488), 0);
    assert_eq!(read_u32(reader.sector(1), 492), u32::MAX);
}

fn accepts_depth(remaining: usize, children: &[Node<'_>]) -> Result<(), FormatError> {
    if remaining == 0 {
        return validate_tree(children, 0);
    }
    accepts_depth(remaining - 1, &[Node::directory("D", children).unwrap()])
}

#[test]
fn directory_nesting_is_limited() {
    assert_eq!(accepts_depth(16, &[]), Ok(()));
    assert_eq!(accepts_depth(17, &[]), Err(FormatError::DirectoriesTooDeep { maximum: 16 }));
}

#[test]
fn device_errors_are_returned() {
    let mut device = blank_device();
    device.fails = true;
    assert_eq!(format(&mut device, &options(), &[]), Err(Error::Device(WriteFailed)));
}
