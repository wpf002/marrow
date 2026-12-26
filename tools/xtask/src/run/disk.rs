//! The disk of `make run`, which keeps what the system writes when the system is built again.

use std::ffi::c_int;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::Path;

use diskimage::BLOCK_SIZE;

use crate::image::{ESP_BLOCKS, ESP_FIRST_BLOCK, replace};
use crate::root_volume;

const COPY_BYTES: usize = 1024 * 1024;

unsafe extern "C" {
    // SAFETY: POSIX declares it like this, and it takes any number and fails for a bad one.
    safe fn dup(descriptor: c_int) -> c_int;
}

/// Shows that nothing else uses the disk. The lock is on a file beside the disk, because
/// [`prepare`] puts another file in the place of the disk itself. A machine that still ran with the
/// old one would lose everything it writes.
pub struct DiskLock(File);

impl DiskLock {
    pub fn take(disk: &Path) -> Result<Self, String> {
        let mut path = disk.as_os_str().to_owned();
        path.push(".lock");
        let path = Path::new(&path);
        let describe = |error: io::Error| format!("cannot lock {}: {error}", path.display());
        let file = File::create(path).map_err(describe)?;
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(TryLockError::WouldBlock) => Err(format!(
                "{} is in use by another `make run`. Close its window first",
                disk.display()
            )),
            Err(TryLockError::Error(error)) => Err(describe(error)),
        }
    }

    /// Keeps the disk locked until this process ends, also if it turns into another program.
    pub fn keep(self) -> Result<(), String> {
        // The standard library closes its descriptors at that moment. A duplicate stays open and
        // shares the lock.
        if dup(self.0.as_raw_fd()) < 0 {
            return Err(format!("cannot keep the disk locked: {}", io::Error::last_os_error()));
        }
        Ok(())
    }
}

/// Makes `disk` ready to boot what `image` holds. A new disk is a copy of the image. On one that
/// exists, the EFI partition and the files in `/bin` are replaced, and the rest is kept.
///
/// All of that happens to a copy, which takes the place of the disk only if everything succeeded.
pub fn prepare(image: &Path, disk: &Path) -> Result<(), String> {
    let is_new = !disk
        .try_exists()
        .map_err(|error| format!("cannot look for {}: {error}", disk.display()))?;
    if is_new {
        return replace(disk, |partial| copy(image, partial));
    }
    let result = replace(disk, |partial| {
        copy(disk, partial)?;
        update_boot_files(image, partial)?;
        root_volume::update_programs(image, partial)
    });
    result.map_err(|error| {
        format!(
            "cannot put the new system on {}, which is unchanged: {error}\n\
             Run `make reset-disk` to start afresh. This deletes all files on that disk",
            disk.display()
        )
    })
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|error| format!("cannot copy {}: {error}", from.display()))
}

/// Copies the EFI partition, after making sure that both disks have it at the same place.
fn update_boot_files(image: &Path, disk: &Path) -> Result<(), String> {
    let describe = |error: io::Error| error.to_string();
    let image = File::open(image).map_err(describe)?;
    let disk = OpenOptions::new().read(true).write(true).open(disk).map_err(describe)?;
    let size = image.metadata().map_err(describe)?.len();
    let esp = ESP_FIRST_BLOCK * BLOCK_SIZE as u64;
    let has_same_layout = size == disk.metadata().map_err(describe)?.len()
        && read(&image, 0, esp).map_err(describe)? == read(&disk, 0, esp).map_err(describe)?;
    if !has_same_layout {
        return Err("it has other partitions than the image".to_owned());
    }
    let end = esp + ESP_BLOCKS * BLOCK_SIZE as u64;
    for offset in (esp..end).step_by(COPY_BYTES) {
        let length = (end - offset).min(COPY_BYTES as u64);
        read(&image, offset, length)
            .and_then(|bytes| disk.write_all_at(&bytes, offset))
            .map_err(describe)?;
    }
    disk.sync_all().map_err(describe)
}

fn read(file: &File, offset: u64, length: u64) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; length as usize];
    file.read_exact_at(&mut bytes, offset)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use marrowfs::{Attributes, Kind, Name, NodeId, Volume};

    use super::*;
    use crate::image::{self, ROOT_FIRST_BLOCK};
    use crate::root_volume::{PartitionFile, open_root};

    const ROOT: NodeId = Volume::<PartitionFile>::ROOT;

    struct Files(PathBuf);

    impl Files {
        fn new(name: &str) -> Self {
            let directory =
                std::env::temp_dir().join(format!("xtask-{}-{name}", std::process::id()));
            fs::create_dir_all(&directory).unwrap();
            Self(directory)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        /// Builds an image whose files all hold `text`.
        fn image(&self, text: &str, programs: &[&str]) -> PathBuf {
            let paths: Vec<PathBuf> =
                ["loader", "kernel"].iter().chain(programs).map(|name| self.path(name)).collect();
            for path in &paths {
                fs::write(path, text).unwrap();
            }
            let image = self.path("image");
            image::build(&paths[0], &paths[1], &paths[2..], &image).unwrap();
            image
        }

        fn has_no_partial_file(&self) -> bool {
            !self.path("disk.partial").exists()
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                eprintln!("cannot remove {}: {error}", self.0.display());
            }
        }
    }

    fn name(text: &str) -> Name<'_> {
        Name::new(text).unwrap()
    }

    fn contents(volume: &mut Volume<PartitionFile>, path: &[&str]) -> Option<String> {
        let mut node = ROOT;
        for part in path {
            node = volume.lookup(node, name(part)).ok()?.node;
        }
        let mut bytes = vec![0; volume.status(node).unwrap().size as usize];
        volume.read_at(node, 0, &mut bytes).unwrap();
        Some(String::from_utf8(bytes).unwrap())
    }

    fn write(volume: &mut Volume<PartitionFile>, directory: NodeId, file: &str, text: &str) {
        let node = volume.create(directory, name(file), Kind::File, Attributes::DEFAULT).unwrap();
        volume.write_at(node, 0, text.as_bytes()).unwrap();
    }

    #[test]
    fn a_new_system_keeps_the_files_of_the_old_one() {
        let files = Files::new("update");
        let disk = files.path("disk");
        let image = files.image("old", &["hello", "gone"]);
        prepare(&image, &disk).unwrap();
        assert!(fs::read(&image).unwrap() == fs::read(&disk).unwrap());

        let mut volume = open_root(&disk, false).unwrap();
        let bin = volume.lookup(ROOT, name("bin")).unwrap().node;
        write(&mut volume, ROOT, "mine", "kept");
        volume.create(bin, name("folder"), Kind::Directory, Attributes::DEFAULT).unwrap();
        volume.sync().unwrap();
        drop(volume);

        let image = files.image("new", &["hello", "added"]);
        let image_before = fs::read(&image).unwrap();
        prepare(&image, &disk).unwrap();
        assert!(fs::read(&image).unwrap() == image_before);
        let mut volume = open_root(&disk, true).unwrap();
        assert_eq!(contents(&mut volume, &["mine"]).as_deref(), Some("kept"));
        assert_eq!(contents(&mut volume, &["bin", "hello"]).as_deref(), Some("new"));
        assert_eq!(contents(&mut volume, &["bin", "added"]).as_deref(), Some("new"));
        assert_eq!(contents(&mut volume, &["bin", "gone"]), None);
        assert!(volume.lookup(bin, name("folder")).is_ok());
        volume.check().unwrap();
        let boot = ..ROOT_FIRST_BLOCK as usize * BLOCK_SIZE;
        assert!(fs::read(&disk).unwrap()[boot] == image_before[boot]);
        assert!(files.has_no_partial_file());
    }

    #[test]
    fn a_disk_that_does_not_fit_stays_as_it_is() {
        let files = Files::new("refusal");
        let disk = files.path("disk");
        let image = files.image("system", &["hello"]);
        let refuse = |change: &dyn Fn(&mut Vec<u8>), reason: &str| {
            let mut bytes = fs::read(&image).unwrap();
            change(&mut bytes);
            fs::write(&disk, &bytes).unwrap();
            let error = prepare(&image, &disk).unwrap_err();
            assert!(error.contains(reason) && error.contains("make reset-disk"), "{error}");
            assert!(fs::read(&disk).unwrap() == bytes);
            assert!(files.has_no_partial_file());
        };
        let root = ROOT_FIRST_BLOCK as usize * BLOCK_SIZE;
        refuse(&|bytes| bytes.truncate(root), "other partitions");
        refuse(&|bytes| bytes[1024] ^= 1, "other partitions");
        refuse(&|bytes| bytes[root..root + 2 * 1024 * 1024].fill(0), "no MarrowFS volume");
        // The first commit after the format lies in the second superblock and has moved the table.
        refuse(&|bytes| bytes[root + 2 * 4096..root + 256 * 4096].fill(1), "damaged");
    }

    #[test]
    fn a_folder_with_the_name_of_a_program_is_not_replaced() {
        let files = Files::new("folder");
        let disk = files.path("disk");
        let image = files.image("system", &["hello"]);
        prepare(&image, &disk).unwrap();
        let mut volume = open_root(&disk, false).unwrap();
        let bin = volume.lookup(ROOT, name("bin")).unwrap().node;
        volume.remove(bin, name("hello")).unwrap();
        volume.create(bin, name("hello"), Kind::Directory, Attributes::DEFAULT).unwrap();
        volume.sync().unwrap();
        drop(volume);
        let before = fs::read(&disk).unwrap();
        let error = prepare(&image, &disk).unwrap_err();
        assert!(error.contains("/bin/hello: the name exists already"), "{error}");
        assert!(fs::read(&disk).unwrap() == before);
    }
}
