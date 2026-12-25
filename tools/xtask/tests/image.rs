//! Checks the disk image with tools that share no code with this project.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The first partition, with FAT32.
const PARTITION_OFFSET: usize = 1024 * 1024;
const PARTITION_SIZE: usize = 64 * 1024 * 1024;

struct Built {
    directory: PathBuf,
    image: PathBuf,
    loader: Vec<u8>,
    kernel: Vec<u8>,
}

fn build(name: &str) -> Built {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name} with, odd name"));
    fs::create_dir_all(&directory).unwrap();
    let loader: Vec<u8> = (0..70_001_u32).map(|index| (index % 253) as u8).collect();
    let kernel: Vec<u8> = (0..3_000_017_u32).map(|index| (index * 7 % 251) as u8).collect();
    fs::write(directory.join("loader"), &loader).unwrap();
    fs::write(directory.join("kernel"), &kernel).unwrap();
    let image = directory.join("disk.img");
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command.arg("image");
    command.arg("--loader").arg(directory.join("loader"));
    command.arg("--kernel").arg(directory.join("kernel"));
    for program in ["first", "second"] {
        fs::write(directory.join(program), program.repeat(30_000)).unwrap();
        command.arg("--program").arg(directory.join(program));
    }
    command.arg("--out").arg(&image);
    run(&mut command);
    Built { directory, image, loader, kernel }
}

fn run(command: &mut Command) -> String {
    let output = command.output().unwrap_or_else(|error| {
        panic!("cannot run {:?}, see scripts/bootstrap.sh: {error}", command.get_program())
    });
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{command:?} ended with {}:\n{text}", output.status);
    text
}

fn mtools(program: &str, image: &Path) -> Command {
    let mut command = Command::new(program);
    command.arg("-i").arg(format!("{}@@{PARTITION_OFFSET}", image.display()));
    command
}

#[test]
fn sgdisk_accepts_the_partition_table() {
    let built = build("sgdisk");
    let report = run(Command::new("sgdisk").arg("--verify").arg(&built.image));
    assert!(report.contains("No problems found"), "{report}");
    let details = run(Command::new("sgdisk").arg("--info=1").arg(&built.image));
    assert!(details.contains("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"), "{details}");
    assert!(details.contains("First sector: 2048 "), "{details}");
    let details = run(Command::new("sgdisk").arg("--info=2").arg(&built.image));
    assert!(details.contains("2D9B0C5E-7A41-4F3B-9C06-4D6172726F77"), "{details}");
    assert!(details.contains("First sector: 133120 "), "{details}");
    assert!(details.contains("Partition size: 131072 sectors"), "{details}");
    assert!(details.contains("Partition name: 'MarrowOS Root'"), "{details}");
}

#[test]
fn mtools_reads_both_files_back_unchanged() {
    let built = build("mtools");
    let expected =
        [("::/EFI/BOOT/BOOTX64.EFI", &built.loader), ("::/marrow/kernel.elf", &built.kernel)];
    for (path, contents) in expected {
        run(mtools("mdir", &built.image).arg(path));
        let copy = built.directory.join("copy");
        run(mtools("mcopy", &built.image).arg("-n").arg("-o").arg(path).arg(&copy));
        assert!(fs::read(&copy).unwrap() == *contents, "{path} differs");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn fsck_finds_nothing_to_repair() {
    let built = build("fsck");
    let image = fs::read(&built.image).unwrap();
    let volume = built.directory.join("volume.img");
    fs::write(&volume, &image[PARTITION_OFFSET..PARTITION_OFFSET + PARTITION_SIZE]).unwrap();
    let report = run(Command::new("/sbin/fsck_msdos").arg("-n").arg(&volume));
    assert!(!report.contains("FIXED") && !report.contains("?"), "{report}");
}

#[test]
fn the_same_inputs_give_the_same_image() {
    let first = build("first");
    let second = build("second");
    assert!(fs::read(first.image).unwrap() == fs::read(second.image).unwrap());
}
