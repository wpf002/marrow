//! The cases for disks. Each one makes images of its own and compares them with what the guest must
//! have written.
//!
//! The pattern, the seeds, the sector numbers and the lines on serial are mirrored in
//! `kernel/src/guest_tests/storage.rs`.

use std::fs;
use std::path::{Path, PathBuf};

use super::{DEFAULT_MEMORY, LARGE_MEMORY, check_case};
use crate::guest::Guest;
use crate::harness::{BootEnd, EarlierBoot, TestCase};
use crate::qemu::option_value;
use crate::rig::Rig;

const IMAGE_SIZE: u64 = 16 << 20;
const BACKGROUND_SEED: u64 = 0;

const CHECK_HIGH_PASSED: &str = "[info] test passed: storage-check-high";
const CHECK_PASSED: &str = "[info] test passed: storage-check";
const LOAD_PASSED: &str = "[info] test passed: storage-load";
const ERRORS_PASSED: &str = "[info] test passed: storage-errors";
const SILENCE_PASSED: &str = "[info] test passed: storage-silence";

const LOAD_FIRST_SECTOR: u64 = 1000;
const LOAD_SECTORS: u64 = 300;
const LOAD_THREADS: u64 = 4;
const LOAD_FINAL_SEED: u64 = 0x40;

const UNREADABLE_SECTOR: u64 = 2000;
const UNWRITABLE_SECTOR: u64 = 3000;
const ERRORS_SEED: u64 = 0x50;

const SILENCE_WANTED: &str = "[info] storage: the disk may fall silent";
const ANSWERS_WANTED: &str = "[info] storage: the disk may answer again";
const LASTING_SILENCE_WANTED: &str = "[info] storage: the disk may fall silent for good";

/// Which kind of disk the machine has, apart from its file.
#[derive(Clone, Copy)]
struct Model {
    /// As QEMU's `-device` takes it, without the drive. Each disk has a line of its own.
    devices: &'static [&'static str],
    sector_size: u64,
}

const NVME: Model = Model { devices: &["nvme,serial=MARROWTEST-N"], sector_size: 512 };

/// The adapter is that of the machine, which also has the image on it.
const AHCI: Model = Model {
    devices: &["ide-hd,bus=ide.1,serial=MARROWTEST-A,rerror=report,werror=report"],
    sector_size: 512,
};

pub const ALL: &[TestCase] = &[
    TestCase { rig: Some(|directory| persistence(directory, NVME)), ..persistence_case("nvme") },
    TestCase {
        // Commands of at most 8 KiB, and only two at once.
        rig: Some(|directory| {
            let devices = &[
                "nvme,serial=MARROWTEST-N,logical_block_size=4096,physical_block_size=4096,mdts=1,mqes=2",
            ];
            persistence(directory, Model { devices, sector_size: 4096 })
        }),
        ..persistence_case("nvme-4096")
    },
    TestCase {
        rig: Some(|directory| persistence(directory, NVME)),
        ..high_buffers_case("nvme-6g")
    },
    TestCase {
        rig: Some(|directory| {
            // The last one has metadata, so the guest must leave it alone.
            let devices = &[
                "nvme,serial=MARROWTEST-N,id=controller -device nvme-ns,bus=controller,nsid=2",
                "nvme-ns,bus=controller,nsid=5",
                "nvme-ns,bus=controller,nsid=7,ms=8",
            ];
            let mut rig = Disks::new(directory, Model { devices, sector_size: 512 }, load_seed)?;
            rig.disks[2].seed_of = |_, _| BACKGROUND_SEED;
            Ok(Box::new(rig))
        }),
        warnings: &["nvme0n7 is not used: not supported: sectors with metadata"],
        ..check_case("nvme-load", "storage-load", LOAD_PASSED, DEFAULT_MEMORY)
    },
    TestCase {
        rig: Some(|directory| errors(directory, NVME)),
        ..check_case("nvme-errors", "storage-errors", ERRORS_PASSED, DEFAULT_MEMORY)
    },
    TestCase {
        rig: Some(|directory| silence(directory, NVME)),
        warnings: &["nvme0: no answer, resetting the device", "nvme0: given up: too many resets"],
        ..check_case("nvme-silence", "storage-silence", SILENCE_PASSED, DEFAULT_MEMORY)
    },
    TestCase { rig: Some(|directory| persistence(directory, AHCI)), ..persistence_case("ahci") },
    TestCase {
        rig: Some(|directory| persistence(directory, AHCI)),
        ..high_buffers_case("ahci-6g")
    },
    TestCase {
        rig: Some(|directory| {
            let devices = &[
                "ide-hd,bus=ide.1,serial=MARROWTEST-A1",
                "ide-cd,bus=ide.2 -device ich9-ahci,id=second -device ide-hd,bus=second.3,serial=MARROWTEST-A2",
            ];
            Ok(Box::new(Disks::new(directory, Model { devices, sector_size: 512 }, load_seed)?))
        }),
        ..check_case("ahci-load", "storage-load", LOAD_PASSED, DEFAULT_MEMORY)
    },
    TestCase {
        rig: Some(|directory| errors(directory, AHCI)),
        ..check_case("ahci-errors", "storage-errors", ERRORS_PASSED, DEFAULT_MEMORY)
    },
    TestCase {
        rig: Some(|directory| silence(directory, AHCI)),
        warnings: &["sata1: no answer, resetting the device", "sata1: given up: too many resets"],
        ..check_case("ahci-silence", "storage-silence", SILENCE_PASSED, DEFAULT_MEMORY)
    },
];

const fn persistence_case(name: &'static str) -> TestCase {
    TestCase {
        earlier_boots: &[EarlierBoot::Test { guest_test: "storage-write", end: BootEnd::Passed }],
        ..check_case(name, "storage-check", CHECK_PASSED, DEFAULT_MEMORY)
    }
}

/// The guest leaves no memory below 4 GiB to the drivers.
const fn high_buffers_case(name: &'static str) -> TestCase {
    TestCase {
        earlier_boots: &[EarlierBoot::Test {
            guest_test: "storage-write-high",
            end: BootEnd::Passed,
        }],
        ..check_case(name, "storage-check-high", CHECK_HIGH_PASSED, LARGE_MEMORY)
    }
}

/// Gives the seed of a sector, from its number and the number of sectors on the disk.
type SeedOf = fn(u64, u64) -> u64;

struct Disk {
    file: PathBuf,
    seed_of: SeedOf,
}

/// What stands between the image and the device.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    None,
    /// One sector can't be read, one can't be written, and no flush succeeds.
    Errors,
    /// The host can hold back all requests.
    Throttle,
}

struct Disks {
    model: Model,
    disks: Vec<Disk>,
    filter: Filter,
    exercise: fn(&mut Guest) -> Result<(), String>,
}

fn persistence(directory: &Path, model: Model) -> Result<Box<dyn Rig>, String> {
    let seed_of = match model.sector_size {
        512 => persistence_seed::<512>,
        _ => persistence_seed::<4096>,
    };
    Ok(Box::new(Disks::new(directory, model, seed_of)?))
}

fn errors(directory: &Path, model: Model) -> Result<Box<dyn Rig>, String> {
    let seed_of = |sector, _| {
        let is_written = (UNWRITABLE_SECTOR + 1..=UNWRITABLE_SECTOR + 300).contains(&sector)
            || sector == UNWRITABLE_SECTOR - 1;
        if is_written { ERRORS_SEED } else { BACKGROUND_SEED }
    };
    let mut rig = Disks::new(directory, model, seed_of)?;
    rig.filter = Filter::Errors;
    Ok(Box::new(rig))
}

fn silence(directory: &Path, model: Model) -> Result<Box<dyn Rig>, String> {
    let seed_of = |sector, _| if matches!(sector, 5 | 6) { ERRORS_SEED } else { BACKGROUND_SEED };
    let mut rig = Disks::new(directory, model, seed_of)?;
    rig.filter = Filter::Throttle;
    rig.exercise = |guest| {
        for (line, bytes_per_second) in
            [(SILENCE_WANTED, 1), (ANSWERS_WANTED, 0), (LASTING_SILENCE_WANTED, 1)]
        {
            guest.wait_for_line(line)?;
            limit_throughput(guest, bytes_per_second)?;
        }
        Ok(())
    };
    Ok(Box::new(rig))
}

/// Zero is no limit. With one byte per second, no request ends while the guest runs.
fn limit_throughput(guest: &mut Guest, bytes_per_second: u32) -> Result<(), String> {
    guest
        .qmp()?
        .execute(&format!(
            "{{\"execute\":\"qom-set\",\"arguments\":{{\"path\":\"/objects/throttle\",\
             \"property\":\"limits\",\"value\":{{\"bps-total\":{bytes_per_second}}}}}}}"
        ))
        .map(drop)
}

fn persistence_seed<const SECTOR_SIZE: u64>(sector: u64, sector_count: u64) -> u64 {
    let more_than = |bytes: u64| bytes / SECTOR_SIZE + 1;
    let extents = [
        (0, 1, 1),
        (7, 1, 2),
        (11, 3, 3),
        (33, more_than(12 * 1024), 4),
        (101, more_than(300 * 1024), 5),
        (sector_count - 1, 1, 6),
        (sector_count - 9, 3, 7),
    ];
    let covers = |(first, count, _): &(u64, u64, u64)| (*first..first + count).contains(&sector);
    extents.into_iter().find(covers).map_or(BACKGROUND_SEED, |(.., seed)| seed)
}

fn load_seed(sector: u64, _sector_count: u64) -> u64 {
    match sector.checked_sub(LOAD_FIRST_SECTOR).map(|offset| offset / LOAD_SECTORS) {
        Some(thread @ 0..LOAD_THREADS) => LOAD_FINAL_SEED + thread,
        _ => BACKGROUND_SEED,
    }
}

fn sector_contents(seed: u64, sector: u64, sector_size: u64) -> impl Iterator<Item = u8> {
    (0..sector_size / 8).flat_map(move |index| {
        let mut word = (seed << 48 ^ sector << 12 ^ index).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        word = (word ^ word >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        (word ^ word >> 27).to_le_bytes()
    })
}

impl Disks {
    fn new(directory: &Path, model: Model, seed_of: SeedOf) -> Result<Self, String> {
        let sector_size = model.sector_size;
        let background: Vec<u8> = (0..IMAGE_SIZE / sector_size)
            .flat_map(|sector| sector_contents(BACKGROUND_SEED, sector, sector_size))
            .collect();
        let mut disks = Vec::new();
        for index in 0..model.devices.len() {
            let file = directory.join(format!("test-disk-{index}.img"));
            fs::write(&file, &background)
                .map_err(|error| format!("cannot write {}: {error}", file.display()))?;
            disks.push(Disk { file, seed_of });
        }
        Ok(Self { model, disks, filter: Filter::None, exercise: |_| Ok(()) })
    }

    /// Returns the node that the device of a disk uses, named after its number.
    fn block_node(&self, index: usize) -> Result<String, String> {
        let file = option_value(&self.disks[index].file)?;
        let name = format!("node-name=disk{index}");
        let image = |prefix: &str| {
            format!("{prefix}driver=raw,{prefix}file.driver=file,{prefix}file.filename={file}")
        };
        Ok(match self.filter {
            Filter::None => format!("{name},{}", image("")),
            Filter::Throttle => {
                format!("{name},driver=throttle,throttle-group=throttle,{}", image("file."))
            }
            Filter::Errors => {
                let rule = |number, kind| {
                    let rule = format!("inject-error.{number}");
                    format!("{rule}.event=none,{rule}.iotype={kind},{rule}.errno=5,{rule}.once=off")
                };
                format!(
                    "{name},driver=blkdebug,{},{},inject-error.0.sector={UNREADABLE_SECTOR},{},\
                     inject-error.1.sector={UNWRITABLE_SECTOR},{}",
                    image("image."),
                    rule(0, "read"),
                    rule(1, "write"),
                    rule(2, "flush")
                )
            }
        })
    }
}

impl Rig for Disks {
    fn arguments(&self) -> Result<Vec<String>, String> {
        let mut arguments = Vec::new();
        if self.filter == Filter::Throttle {
            arguments.extend(["-object".to_owned(), "throttle-group,id=throttle".to_owned()]);
        }
        for (index, device) in self.model.devices.iter().enumerate() {
            arguments.extend(["-blockdev".to_owned(), self.block_node(index)?]);
            arguments.push("-device".to_owned());
            arguments.extend(format!("{device},drive=disk{index}").split(' ').map(str::to_owned));
        }
        Ok(arguments)
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        (self.exercise)(guest)
    }

    fn verify(&mut self) -> Result<(), String> {
        let sector_size = self.model.sector_size;
        for Disk { file, seed_of } in &self.disks {
            let contents = fs::read(file)
                .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
            check_contents(&contents, sector_size, *seed_of)
                .map_err(|error| format!("{}: {error}", file.display()))?;
        }
        Ok(())
    }
}

fn check_contents(contents: &[u8], sector_size: u64, seed_of: SeedOf) -> Result<(), String> {
    if contents.len() as u64 != IMAGE_SIZE {
        return Err(format!("the image has {} bytes now", contents.len()));
    }
    let sector_count = IMAGE_SIZE / sector_size;
    for (sector, bytes) in (0..).zip(contents.chunks_exact(sector_size as usize)) {
        let seed = seed_of(sector, sector_count);
        if !sector_contents(seed, sector, sector_size).eq(bytes.iter().copied()) {
            return Err(format!("sector {sector} doesn't hold the pattern with seed {seed:#x}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_byte_is_found() {
        let mut contents: Vec<u8> = (0..IMAGE_SIZE / 4096)
            .flat_map(|sector| sector_contents(load_seed(sector, 0), sector, 4096))
            .collect();
        assert_eq!(check_contents(&contents, 4096, load_seed), Ok(()));
        contents[5 * 4096 + 17] ^= 1;
        let error = check_contents(&contents, 4096, load_seed).unwrap_err();
        assert!(error.starts_with("sector 5 "), "{error}");
        assert!(check_contents(&contents[1..], 4096, load_seed).is_err());
    }
}
