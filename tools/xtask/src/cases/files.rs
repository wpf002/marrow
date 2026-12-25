//! The cases for the root filesystem. The machine's own image is the disk under test. The host
//! prepares it before the machine starts, and looks into it afterwards.

mod root_disk;

use std::fs;
use std::path::Path;
use std::time::Duration;

use usertests::files::{ANSWERS_WANTED, SILENCE_WANTED, rounds};

use super::{
    DEFAULT_MEMORY, boot_case, check_boot, check_boot_with_bad_program,
    check_boot_with_damaged_program, check_boot_without_root, check_case,
};
use crate::guest::Guest;
use crate::harness::{BootEnd, DISK_FILE, EarlierBoot, SERIAL_FILE, TestCase, earlier_serial_file};
use crate::rig::Rig;
use crate::serial;
use root_disk::{
    Root, break_program, break_volume, check_failing_files, check_tree, erase_superblocks,
    open_checked, read_partition, replace_program_start,
};

/// Leaves the drive with the image to the NVMe disk below.
const NVME_INTERFACE: &str = "none,id=image";
const NVME_DEVICE: &[&str] = &["-device", "nvme,serial=MARROWROOT,drive=image,bootindex=0"];
const NVME_DRIVE: &str = "image";
/// How QEMU names the default drive of a machine.
const AHCI_DRIVE: &str = "ide0-hd0";

const JUMP_TO_ITSELF: [u8; 2] = [0xeb, 0xfe];
const UNDEFINED_INSTRUCTION: [u8; 2] = [0x0f, 0x0b];

const DAMAGE_WARNING: &str = "the root filesystem is damaged and can only be read: ";

/// The regular commit is the first to flush after the reset, because it waits while the program does.
const LOSS_WARNING: &str = "changes to files aren't safe yet: the disk failed: writes may have been \
                            lost before they were flushed";

pub const ALL: &[TestCase] = &[
    TestCase {
        rig: Some(|directory| RootDisk::on_ahci(directory, |root, _| check_tree(root))),
        ..PERSISTENCE
    },
    TestCase {
        name: "files-nvme",
        rig: Some(|directory| RootDisk::on_nvme(directory, |root, _| check_tree(root))),
        image_interface: NVME_INTERFACE,
        ..PERSISTENCE
    },
    TestCase {
        rig: Some(|directory| RootDisk::on_ahci(directory, |_, logs| check_rounds(logs))),
        ..POWER_LOSS
    },
    TestCase {
        name: "files-power-nvme",
        rig: Some(|directory| RootDisk::on_nvme(directory, |_, logs| check_rounds(logs))),
        image_interface: NVME_INTERFACE,
        ..POWER_LOSS
    },
    consistent_case("files-calls", "[info] test passed: files-calls"),
    consistent_case("files-full", "[info] test passed: files-full"),
    consistent_case("files-load", "[info] test passed: files-load"),
    consistent_case("files-fuzz", "[info] test passed: files-fuzz"),
    consistent_case("files-leaks", "[info] test passed: files-leaks"),
    TestCase {
        rig: Some(|directory| {
            RootDisk::on_ahci(directory, |root, _| {
                check_failing_files(root, &[abi::Error::DiskFailed, abi::Error::WritesLost])
            })
        }),
        warnings: &["changes to files aren't safe yet: "],
        ..consistent_case("files-errors", "[info] test passed: files-errors")
    },
    TestCase {
        warnings: &[DAMAGE_WARNING],
        ..consistent_case("files-read-only", "[info] test passed: files-read-only")
    },
    TestCase {
        rig: Some(|directory| {
            let exercise = |guest: &mut Guest| fall_silent(guest, AHCI_DRIVE);
            Ok(Box::new(RootDisk { exercise, ..RootDisk::new(directory, check_silent_file) }))
        }),
        warnings: &["sata0: no answer, resetting the device", LOSS_WARNING],
        ..check_case(
            "files-silence-ahci",
            "files-silence",
            "[info] test passed: files-silence",
            DEFAULT_MEMORY,
        )
    },
    TestCase {
        rig: Some(|directory| {
            let exercise = |guest: &mut Guest| fall_silent(guest, NVME_DRIVE);
            let arguments = NVME_DEVICE;
            let disk = RootDisk::new(directory, check_silent_file);
            Ok(Box::new(RootDisk { arguments, exercise, ..disk }))
        }),
        image_interface: NVME_INTERFACE,
        warnings: &["nvme0: no answer, resetting the device", LOSS_WARNING],
        ..check_case(
            "files-silence-nvme",
            "files-silence",
            "[info] test passed: files-silence",
            DEFAULT_MEMORY,
        )
    },
    TestCase {
        rig: Some(|directory| DamagedDisk::damaged_by(directory, break_volume)),
        warnings: &[DAMAGE_WARNING],
        ..consistent_case("files-damage", "[info] test passed: files-damage")
    },
    TestCase {
        rig: Some(|directory| RootDisk::on_nvme(directory, |_, _| Ok(()))),
        image_interface: NVME_INTERFACE,
        ..boot_case("boot-nvme", check_boot)
    },
    TestCase {
        rig: Some(|directory| DamagedDisk::damaged_by(directory, break_volume)),
        warnings: &[DAMAGE_WARNING],
        ..boot_case("boot-damaged-root", check_boot)
    },
    TestCase {
        rig: Some(|directory| DamagedDisk::damaged_by(directory, break_program)),
        warnings: &["can't start /bin/hello: can't read the file: Corrupted"],
        ..boot_case("boot-damaged-program", check_boot_with_damaged_program)
    },
    TestCase {
        rig: Some(|directory| {
            replace_program_start(&directory.join(DISK_FILE), &JUMP_TO_ITSELF)?;
            RootDisk::on_ahci(directory, |_, _| Ok(()))
        }),
        warnings: &["/bin/hello still runs, the boot goes on without it"],
        ..boot_case("boot-endless-program", check_boot_with_bad_program)
    },
    TestCase {
        rig: Some(|directory| {
            replace_program_start(&directory.join(DISK_FILE), &UNDEFINED_INSTRUCTION)?;
            RootDisk::on_ahci(directory, |_, _| Ok(()))
        }),
        warnings: &["/bin/hello ended with Some(Killed { vector: 6 })"],
        ..boot_case("boot-crashing-program", check_boot_with_bad_program)
    },
    TestCase {
        rig: Some(|directory| DamagedDisk::damaged_by(directory, erase_superblocks)),
        warnings: &["no root filesystem: can't mount sata0, partition 2: "],
        ..boot_case("boot-without-root", check_boot_without_root)
    },
];

const PERSISTENCE: TestCase = TestCase {
    earlier_boots: &[EarlierBoot { guest_test: "files-write", end: BootEnd::Passed }],
    ..check_case("files-ahci", "files-check", "[info] test passed: files-check", DEFAULT_MEMORY)
};

const POWER_LOSS: TestCase = TestCase {
    earlier_boots: &[
        power_loss(3, 0),
        power_loss(1, 130),
        power_loss(2, 390),
        power_loss(4, 710),
        power_loss(1, 1070),
        power_loss(3, 1430),
        power_loss(2, 50),
    ],
    ..check_case(
        "files-power-ahci",
        "files-rounds-check",
        "[info] test passed: files-rounds-check",
        DEFAULT_MEMORY,
    )
};

const fn power_loss(count: usize, delay_milliseconds: u64) -> EarlierBoot {
    let delay = Duration::from_millis(delay_milliseconds);
    let end = BootEnd::PowerLoss { text: rounds::SAFE_PREFIX, count, delay };
    EarlierBoot { guest_test: "files-rounds", end }
}

/// A case that runs the guest test of the same name. The volume must be consistent at the end.
const fn consistent_case(name: &'static str, passed: &'static str) -> TestCase {
    TestCase {
        rig: Some(|directory| RootDisk::on_ahci(directory, |_, _| Ok(()))),
        ..check_case(name, name, passed, DEFAULT_MEMORY)
    }
}

/// Gets the volume, which is consistent, and the directory of the case with its logs.
type Verify = fn(&mut Root, &Path) -> Result<(), String>;

struct RootDisk {
    directory: Box<Path>,
    arguments: &'static [&'static str],
    exercise: fn(&mut Guest) -> Result<(), String>,
    verify: Verify,
}

impl RootDisk {
    fn new(directory: &Path, verify: Verify) -> Self {
        Self { directory: directory.into(), arguments: &[], exercise: |_| Ok(()), verify }
    }

    fn on_ahci(directory: &Path, verify: Verify) -> Result<Box<dyn Rig>, String> {
        Ok(Box::new(Self::new(directory, verify)))
    }

    fn on_nvme(directory: &Path, verify: Verify) -> Result<Box<dyn Rig>, String> {
        Ok(Box::new(Self { arguments: NVME_DEVICE, ..Self::new(directory, verify) }))
    }
}

impl Rig for RootDisk {
    fn arguments(&self) -> Result<Vec<String>, String> {
        Ok(self.arguments.iter().map(|&argument| argument.to_owned()).collect())
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        (self.exercise)(guest)
    }

    fn verify(&mut self) -> Result<(), String> {
        let mut root = open_checked(&self.directory.join(DISK_FILE))?;
        (self.verify)(&mut root, &self.directory)
    }
}

/// The host has damaged the root partition, so the guest must leave it as it is.
struct DamagedDisk {
    image: Box<Path>,
    partition: Vec<u8>,
}

impl DamagedDisk {
    fn damaged_by(
        directory: &Path,
        damage: fn(&Path) -> Result<(), String>,
    ) -> Result<Box<dyn Rig>, String> {
        let image = directory.join(DISK_FILE);
        damage(&image)?;
        let partition = read_partition(&image)?;
        Ok(Box::new(Self { image: image.into(), partition }))
    }
}

impl Rig for DamagedDisk {
    fn arguments(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn verify(&mut self) -> Result<(), String> {
        let is_same = read_partition(&self.image)? == self.partition;
        if is_same { Ok(()) } else { Err("the guest has changed a damaged volume".to_owned()) }
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn fall_silent(guest: &mut Guest, drive: &str) -> Result<(), String> {
    for (line, bytes_per_second) in [(SILENCE_WANTED, 1), (ANSWERS_WANTED, 0)] {
        guest.wait_for_lines_with(line, 1)?;
        guest.qmp()?.execute(&format!(
            "{{\"execute\":\"block_set_io_throttle\",\"arguments\":{{\"device\":\"{drive}\",\
             \"bps\":{bytes_per_second},\"bps_rd\":0,\"bps_wr\":0,\
             \"iops\":0,\"iops_rd\":0,\"iops_wr\":0}}}}"
        ))?;
    }
    Ok(())
}

fn check_silent_file(root: &mut Root, _directory: &Path) -> Result<(), String> {
    check_failing_files(root, &[abi::Error::WritesLost])
}

fn check_rounds(directory: &Path) -> Result<(), String> {
    let mut logs = Vec::new();
    for number in 1..=POWER_LOSS.earlier_boots.len() {
        logs.push(serial::lines(&read(&directory.join(earlier_serial_file(number)))?));
    }
    logs.push(serial::lines(&read(&directory.join(SERIAL_FILE))?));
    follow_rounds(&logs)
}

/// After every loss of power, the files must be at least as new as the last sync that the guest
/// has logged, and at most one round newer.
fn follow_rounds(boots: &[Vec<String>]) -> Result<(), String> {
    let mut safe = 0;
    for (number, lines) in (1..).zip(boots) {
        let numbers_after = |prefix: &str| {
            let numbers: Vec<Vec<u64>> = lines
                .iter()
                .filter_map(|line| line.split_once(prefix))
                .filter_map(|(_, rest)| rest.split(' ').map(|word| word.parse().ok()).collect())
                .collect();
            numbers
        };
        let found = numbers_after(rounds::FOUND_PREFIX);
        let [found] = &found[..] else {
            return Err(format!("boot {number} logged {} times what it found", found.len()));
        };
        let &[first, last] = &found[..] else {
            return Err(format!("boot {number} found {found:?}, which isn't two rounds"));
        };
        if last < safe || first > safe + 1 || first < last {
            return Err(format!("boot {number} found rounds {first} to {last} after {safe}"));
        }
        safe = last;
        for confirmed in numbers_after(rounds::SAFE_PREFIX) {
            if confirmed != [safe + 1] {
                return Err(format!("boot {number} confirmed round {confirmed:?} after {safe}"));
            }
            safe += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_go_on_where_the_last_boot_was_safe() {
        let follow = |boots: &[&[&str]]| {
            let boots: Vec<Vec<String>> = boots
                .iter()
                .map(|lines| lines.iter().map(|line| format!("[user] 1 rounds: {line}")).collect())
                .collect();
            follow_rounds(&boots)
        };
        let first: &[&str] = &["found 0 0", "safe 1", "safe 2"];
        for next in [["found 2 2"], ["found 3 2"], ["found 3 3"]] {
            assert_eq!(follow(&[first, &next]), Ok(()), "{next:?}");
        }
        for next in ["found 1 1", "found 2 1", "found 4 4", "found 4 3", "found 2 3", "found 2"] {
            assert!(follow(&[first, &[next]]).is_err(), "{next}");
        }
        assert!(follow(&[first, &[]]).is_err());
        assert!(follow(&[&["found 0 0", "safe 2"]]).is_err());
        assert_eq!(follow(&[first, &["found 3 2", "safe 3", "safe 4"], &["found 4 4"]]), Ok(()));
    }
}
