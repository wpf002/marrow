//! The one mounted volume.

use super::filesystem::FileSystem;
use super::partition::Partition;
use crate::drivers::block::BlockDevice;
use crate::task::sleep_lock::SleepLock;
use crate::{info, task, warning};
use abi::Error;
use alloc::sync::Arc;
use core::time::Duration;
use diskimage::gpt::Guid;

/// How long changes stay in memory only, if no program asks for a commit.
const COMMIT_INTERVAL: Duration = Duration::from_secs(5);
const BLOCKS_PER_MIB: u64 = (1 << 20) / marrowfs::BLOCK_SIZE as u64;

/// Held for a whole operation, disk accesses included.
static ROOT: SleepLock<Option<FileSystem<Partition>>> = SleepLock::new(None);

/// Mounts the first partition with the right type, and reports on it. Must be called at most once.
pub fn mount_root(disks: &[Arc<dyn BlockDevice>]) {
    for disk in disks {
        let name = &disk.info().name;
        match Partition::find(disk, Guid::MARROWFS_PARTITION) {
            Ok(Some((number, partition))) => return mount(name, number, partition),
            Ok(None) => {}
            Err(error) => warning!("{name}: can't read the partition table: {error}"),
        }
    }
    warning!("no root filesystem: no disk has a partition for it");
}

fn mount(disk: &str, number: u32, partition: Partition) {
    let mut filesystem = match FileSystem::mount(partition) {
        Ok(filesystem) => filesystem,
        Err(error) => {
            warning!("no root filesystem: can't mount {disk}, partition {number}: {error}");
            return;
        }
    };
    let volume = filesystem.volume();
    info!(
        "root filesystem on {disk}, partition {number}: {} MiB, {} MiB free",
        volume.block_count() / BLOCKS_PER_MIB,
        volume.free_blocks() / BLOCKS_PER_MIB
    );
    if let Some(damage) = volume.damage() {
        warning!("the root filesystem is damaged and can only be read: {damage}");
    }
    *ROOT.lock() = Some(filesystem);
    if let Err(error) = task::spawn("commit", commit_regularly) {
        warning!("changes to files are only safe after a sync: {error}");
    }
}

pub fn has_root() -> bool {
    ROOT.lock().is_some()
}

/// Lets nobody else use the filesystem until `action` is done.
pub fn with_root<Value>(
    action: impl FnOnce(&mut FileSystem<Partition>) -> Result<Value, Error>,
) -> Result<Value, Error> {
    ROOT.lock().as_mut().ok_or(Error::NoFilesystem).and_then(action)
}

fn commit_regularly() {
    loop {
        task::sleep(COMMIT_INTERVAL);
        let result = ROOT.lock().as_mut().map_or(Ok(()), FileSystem::commit_changes);
        if let Err(error) = result {
            warning!("changes to files aren't safe yet: {error}");
        }
    }
}
