//! Tests that use disks. They write only to those whose serial number marks them as test disks. The
//! host fills these with a pattern before and compares every byte afterwards.
//!
//! What a sector holds depends on its number and on a seed. The pattern, the seeds and all sector
//! numbers are mirrored in `tools/xtask/src/cases/storage.rs`.

use super::drivers::is_low_memory_used_up;
use super::threads::run_all;
use super::user;
use crate::drivers::block::{BlockDevice, BlockError, SectorSize};
use crate::drivers::disk::queue::TEST_TIME_LIMIT_MILLISECONDS;
use crate::drivers::registry::block_devices;
use crate::memory::random::Random;
use crate::task;
use crate::{error, info};
use abi::ExitStatus;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use core::time::Duration;
use usertests::{spinner, storm};

type Disk = Arc<dyn BlockDevice>;

const TEST_SERIAL_NUMBER: &str = "MARROWTEST";
const WORD_SIZE: usize = 8;

/// What the host has filled the disks with.
const BACKGROUND_SEED: u64 = 0;
/// Never left on a disk.
const OVERWRITTEN_SEED: u64 = 99;

fn test_disks() -> Vec<Disk> {
    let mut disks = block_devices();
    disks.retain(|disk| disk.info().serial_number.starts_with(TEST_SERIAL_NUMBER));
    if disks.is_empty() {
        error!("storage: no test disk was found");
    }
    disks
}

fn word(seed: u64, sector: u64, index: usize) -> u64 {
    let mut word = (seed << 48 ^ sector << 12 ^ index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    word = (word ^ word >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    word ^ word >> 27
}

/// Whole sectors in memory. They start at an odd address, which no device could use.
struct Sectors {
    bytes: Vec<u8>,
    sector_size: usize,
}

impl Sectors {
    fn new(disk: &Disk, count: u64) -> Self {
        let sector_size = disk.info().sector_size.bytes();
        Self { bytes: vec![0xa5; 1 + count as usize * sector_size], sector_size }
    }

    fn with_pattern(disk: &Disk, first: u64, count: u64, seed: u64) -> Self {
        let mut sectors = Self::new(disk, count);
        let sector_size = sectors.sector_size;
        for (sector, bytes) in (first..).zip(sectors.bytes[1..].chunks_exact_mut(sector_size)) {
            for (index, target) in bytes.chunks_exact_mut(WORD_SIZE).enumerate() {
                target.copy_from_slice(&word(seed, sector, index).to_le_bytes());
            }
        }
        sectors
    }

    fn bytes(&mut self) -> &mut [u8] {
        &mut self.bytes[1..]
    }

    /// Returns the first sector that isn't as `seed_of` wants it.
    fn find_mismatch(&self, first: u64, seed_of: impl Fn(u64) -> u64) -> Option<u64> {
        let sectors = (first..).zip(self.bytes[1..].chunks_exact(self.sector_size));
        let mut wrong = sectors.filter(|(sector, bytes)| {
            let seed = seed_of(*sector);
            let mut words = bytes.chunks_exact(WORD_SIZE).enumerate();
            words.any(|(index, bytes)| *bytes != word(seed, *sector, index).to_le_bytes())
        });
        wrong.next().map(|(sector, _)| sector)
    }
}

fn succeeds(disk: &Disk, what: &str, first: u64, result: Result<(), BlockError>) -> bool {
    if let Err(error) = result {
        error!("storage: {what} sector {first} of {}: {error}", disk.info().name);
    }
    result.is_ok()
}

fn write(disk: &Disk, first: u64, count: u64, seed: u64) -> bool {
    let mut data = Sectors::with_pattern(disk, first, count, seed);
    succeeds(disk, "writing", first, disk.write(first, data.bytes()))
}

fn holds(disk: &Disk, first: u64, count: u64, seed_of: impl Fn(u64) -> u64) -> bool {
    let mut data = Sectors::new(disk, count);
    if !succeeds(disk, "reading", first, disk.read(first, data.bytes())) {
        return false;
    }
    let mismatch = data.find_mismatch(first, seed_of);
    if let Some(sector) = mismatch {
        error!("storage: sector {sector} of {} has the wrong contents", disk.info().name);
    }
    mismatch.is_none()
}

fn whole_disk_holds(disk: &Disk, seed_of: impl Fn(u64) -> u64) -> bool {
    /// Not a multiple of what one command moves.
    const STEP: u64 = 333;
    let end = disk.info().sector_count;
    (0..end).step_by(STEP as usize).all(|first| holds(disk, first, STEP.min(end - first), &seed_of))
}

struct Extent {
    first: u64,
    count: u64,
    seed: u64,
}

/// What the first boot writes.
fn first_extents(disk: &Disk) -> [Extent; 6] {
    let info = disk.info();
    let more_than = |bytes: usize| (bytes / info.sector_size.bytes() + 1) as u64;
    [
        Extent { first: 0, count: 1, seed: 1 },
        Extent { first: 7, count: 1, seed: 2 },
        Extent { first: 11, count: 3, seed: 3 },
        Extent { first: 33, count: more_than(12 * 1024), seed: 4 },
        Extent { first: 101, count: more_than(300 * 1024), seed: 5 },
        Extent { first: info.sector_count - 1, count: 1, seed: 6 },
    ]
}

/// What the second boot adds.
fn second_extent(disk: &Disk) -> Extent {
    Extent { first: disk.info().sector_count - 9, count: 3, seed: 7 }
}

fn seed_in(extents: &[Extent], sector: u64) -> u64 {
    let covers = |extent: &&Extent| (extent.first..extent.first + extent.count).contains(&sector);
    extents.iter().find(covers).map_or(BACKGROUND_SEED, |extent| extent.seed)
}

pub fn write_disks() -> bool {
    let disks = test_disks();
    !disks.is_empty() && disks.iter().all(|disk| refuses_wrong_requests(disk) && fill(disk))
}

fn refuses_wrong_requests(disk: &Disk) -> bool {
    let end = disk.info().sector_count;
    let mut data = Sectors::with_pattern(disk, 0, 2, OVERWRITTEN_SEED);
    let size = data.sector_size;
    let requests = [
        (end - 1, 0..2 * size, Err(BlockError::OutOfRange)),
        (end, 0..size, Err(BlockError::OutOfRange)),
        (u64::MAX, 0..size, Err(BlockError::OutOfRange)),
        (0, 0..size - 1, Err(BlockError::PartialSector)),
        (0, 0..size + 1, Err(BlockError::PartialSector)),
        (end, 0..0, Ok(())),
    ];
    requests.into_iter().all(|(first, range, expected): (_, Range<usize>, _)| {
        let data = &mut data.bytes()[range];
        let results = (disk.write(first, data), disk.read(first, data));
        if results != (expected, expected) {
            error!("storage: {} bytes at sector {first} gave {results:?}", data.len());
        }
        results == (expected, expected)
    })
}

fn fill(disk: &Disk) -> bool {
    let extents = first_extents(disk);
    let write_all = |seed_of: fn(&Extent) -> u64| {
        extents.iter().all(|extent| write(disk, extent.first, extent.count, seed_of(extent)))
    };
    whole_disk_holds(disk, |_| BACKGROUND_SEED)
        && write_all(|_| OVERWRITTEN_SEED)
        && write_all(|extent| extent.seed)
        && succeeds(disk, "flushing", 0, disk.flush())
        && whole_disk_holds(disk, |sector| seed_in(&extents, sector))
}

pub fn check_disks() -> bool {
    let disks = test_disks();
    !disks.is_empty()
        && disks.iter().all(|disk| {
            let Extent { first, count, seed } = second_extent(disk);
            whole_disk_holds(disk, |sector| seed_in(&first_extents(disk), sector))
                && write(disk, first, count, seed)
                && succeeds(disk, "flushing", 0, disk.flush())
        })
}

pub fn write_disks_high() -> bool {
    is_low_memory_used_up() && write_disks()
}

pub fn check_disks_high() -> bool {
    is_low_memory_used_up() && check_disks()
}

const LOAD_THREADS: u64 = 4;
/// Each thread writes only to sectors of its own.
const LOAD_FIRST_SECTOR: u64 = 1000;
const LOAD_SECTORS: u64 = 300;
/// What each thread leaves behind, plus its number.
const LOAD_FINAL_SEED: u64 = 0x40;

/// Threads use all disks at once, while others keep the CPU busy and programs come and go.
pub fn load() -> bool {
    const BUSY_THREADS: usize = 2;
    static FAILURES: AtomicUsize = AtomicUsize::new(0);
    static ARE_DISKS_DONE: AtomicBool = AtomicBool::new(false);
    static WORK: AtomicU64 = AtomicU64::new(0);
    let disks = test_disks();
    if disks.is_empty() {
        return false;
    }
    let busy = (0..BUSY_THREADS).map(|_| {
        task::spawn("busy", || {
            while !ARE_DISKS_DONE.load(Ordering::Relaxed) {
                WORK.fetch_add(1, Ordering::Relaxed);
            }
        })
    });
    let busy: Vec<_> = busy.collect();
    let programs = task::spawn("programs", || {
        let programs = [
            ("storm", storm::argument(storm::WAITING_PARENT, 1), ExitStatus::Exited(0)),
            ("storm", storm::argument(storm::WAITING_PARENT, 2), ExitStatus::Exited(0)),
            ("spinner", 40_000_000, ExitStatus::Exited(spinner::EXIT_CODE)),
        ];
        if !user::run_together(&programs) {
            FAILURES.fetch_add(1, Ordering::Relaxed);
        }
    });
    let users =
        disks.iter().flat_map(|disk| (0..LOAD_THREADS).map(|thread| (disk.clone(), thread)));
    let have_started = run_all("disk user", users, |(disk, thread)| {
        if !use_region(&disk, thread) {
            FAILURES.fetch_add(1, Ordering::Relaxed);
        }
    });
    ARE_DISKS_DONE.store(true, Ordering::Relaxed);
    let mut all_started = have_started;
    for started in busy.into_iter().chain([programs]) {
        match started {
            Ok(handle) => handle.join(),
            Err(error) => {
                error!("storage: {error}");
                all_started = false;
            }
        }
    }
    all_started && FAILURES.load(Ordering::Relaxed) == 0 && WORK.load(Ordering::Relaxed) != 0
}

/// Writes and reads random parts of the region and keeps track of what every sector must hold.
fn use_region(disk: &Disk, thread: u64) -> bool {
    const ROUNDS: u64 = 40;
    const MOST_SECTORS: u64 = 90;
    const FIRST_SEED: u64 = 0x100;
    let region_start = LOAD_FIRST_SECTOR + thread * LOAD_SECTORS;
    let mut seeds = vec![BACKGROUND_SEED; LOAD_SECTORS as usize];
    let mut random = Random::new(thread + 1);
    for round in 0..ROUNDS {
        let start = random.below(LOAD_SECTORS);
        let count = 1 + random.below(MOST_SECTORS.min(LOAD_SECTORS - start));
        let seed = FIRST_SEED + thread * ROUNDS + round;
        if !write(disk, region_start + start, count, seed) {
            return false;
        }
        seeds[start as usize..][..count as usize].fill(seed);
        let start = random.below(LOAD_SECTORS);
        let count = 1 + random.below(MOST_SECTORS.min(LOAD_SECTORS - start));
        let seed_of = |sector| seeds[(sector - region_start) as usize];
        let is_right = holds(disk, region_start + start, count, seed_of)
            // Before the regions, where nobody writes.
            && holds(disk, random.below(LOAD_FIRST_SECTOR - 1), 1, |_| BACKGROUND_SEED);
        if !is_right || round % 8 == 0 && !succeeds(disk, "flushing", 0, disk.flush()) {
            return false;
        }
    }
    write(disk, region_start, LOAD_SECTORS, LOAD_FINAL_SEED + thread)
        && succeeds(disk, "flushing", 0, disk.flush())
        && holds(disk, region_start, LOAD_SECTORS, |_| LOAD_FINAL_SEED + thread)
}

/// The host makes reads of the one sector and writes to the other fail, and every flush, which shows
/// that flushes reach the disk.
const UNREADABLE_SECTOR: u64 = 2000;
const UNWRITABLE_SECTOR: u64 = 3000;
const ERRORS_SEED: u64 = 0x50;

/// More errors than timeouts are allowed in a row. A thread reads good sectors meanwhile.
pub fn errors() -> bool {
    const ROUNDS: usize = 6;
    static FAILURES: AtomicUsize = AtomicUsize::new(0);
    let disks = test_disks();
    let [disk] = &disks[..] else { return false };
    if disk.info().sector_size != SectorSize::Bytes512 {
        error!("storage: the sector numbers are meant for sectors of 512 bytes");
        return false;
    }
    let neighbour = disk.clone();
    let reader = task::spawn("reader", move || {
        for first in 0..200 {
            if !holds(&neighbour, first, 5, |_| BACKGROUND_SEED) {
                FAILURES.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    let is_background = |first, count| holds(disk, first, count, |_| BACKGROUND_SEED);
    let all_hold = (0..ROUNDS).all(|_| {
        fails(disk, "reading", |data| disk.read(UNREADABLE_SECTOR, data), 1)
            && is_background(UNREADABLE_SECTOR - 1, 1)
            && fails(disk, "reading", |data| disk.read(UNREADABLE_SECTOR - 299, data), 300)
            && is_background(UNREADABLE_SECTOR + 1, 300)
            && fails(disk, "writing", |data| disk.write(UNWRITABLE_SECTOR, data), 1)
            && write(disk, UNWRITABLE_SECTOR - 1, 1, ERRORS_SEED)
            && write(disk, UNWRITABLE_SECTOR + 1, 300, ERRORS_SEED)
            && fails(disk, "flushing", |_| disk.flush(), 0)
            && holds(disk, UNWRITABLE_SECTOR + 1, 300, |_| ERRORS_SEED)
            && is_background(UNWRITABLE_SECTOR, 1)
    });
    match reader {
        Ok(handle) => handle.join(),
        Err(error) => {
            error!("storage: {error}");
            return false;
        }
    }
    all_hold && FAILURES.load(Ordering::Relaxed) == 0
}

fn fails(
    disk: &Disk,
    what: &str,
    request: impl Fn(&mut [u8]) -> Result<(), BlockError>,
    count: u64,
) -> bool {
    let result = request(Sectors::with_pattern(disk, 0, count, OVERWRITTEN_SEED).bytes());
    let has_failed = matches!(result, Err(BlockError::Device(_)));
    if !has_failed {
        error!("storage: {what} should have failed but gave {result:?}");
    }
    has_failed
}

const SILENCE_WANTED: &str = "storage: the disk may fall silent";
const ANSWERS_WANTED: &str = "storage: the disk may answer again";
const LASTING_SILENCE_WANTED: &str = "storage: the disk may fall silent for good";

/// The host keeps the disk from answering, lets it answer, and then silences it for good.
pub fn silence() -> bool {
    const TIME_LIMIT_MILLISECONDS: u64 = 1500;
    static FAILURES: AtomicUsize = AtomicUsize::new(0);
    let disks = test_disks();
    let [disk] = &disks[..] else { return false };
    if !holds(disk, 0, 300, |_| BACKGROUND_SEED) {
        return false;
    }
    TEST_TIME_LIMIT_MILLISECONDS.store(TIME_LIMIT_MILLISECONDS, Ordering::Relaxed);
    info!("{SILENCE_WANTED}");
    if !read_until(disk, |result| result == Err(BlockError::TimedOut)) {
        return false;
    }
    // No limit holds back a flush. Its success shows that the disk isn't given up yet.
    if !succeeds(disk, "flushing", 0, disk.flush()) || !write_times_out(disk) {
        return false;
    }
    info!("{ANSWERS_WANTED}");
    if !read_until(disk, |result| result == Ok(()))
        || !write(disk, 5, 2, ERRORS_SEED)
        || !reports_lost_writes(disk)
        || !succeeds(disk, "flushing", 0, disk.flush())
        || !holds(disk, 7, 300, |_| BACKGROUND_SEED)
    {
        return false;
    }
    info!("{LASTING_SILENCE_WANTED}");
    let users = (0..3).map(|_| disk.clone());
    let have_started = run_all("disk user", users, |disk| {
        if !read_until(&disk, |result| result == Err(BlockError::Unavailable)) {
            FAILURES.fetch_add(1, Ordering::Relaxed);
        }
    });
    let mut data = Sectors::new(disk, 1);
    let results = [disk.read(0, data.bytes()), disk.write(0, data.bytes()), disk.flush()];
    if results != [Err(BlockError::Unavailable); 3] {
        error!("storage: the given up disk answered {results:?}");
        return false;
    }
    have_started && FAILURES.load(Ordering::Relaxed) == 0
}

/// The reset may have cost the writes from before, so the flush after it must not confirm them.
fn reports_lost_writes(disk: &Disk) -> bool {
    let result = disk.flush();
    if result != Err(BlockError::WritesLost) {
        error!("storage: the flush after a reset gave {result:?}");
    }
    result == Err(BlockError::WritesLost)
}

/// Writes what the sector holds anyway, because the disk may still do it.
fn write_times_out(disk: &Disk) -> bool {
    const SECTOR: u64 = 40;
    let mut data = Sectors::with_pattern(disk, SECTOR, 1, BACKGROUND_SEED);
    let result = disk.write(SECTOR, data.bytes());
    if result != Err(BlockError::TimedOut) {
        error!("storage: a write to a silent disk gave {result:?}");
    }
    result == Err(BlockError::TimedOut)
}

/// Repeats a read until its result is as wanted. Before that, it may succeed or time out, but never
/// with wrong data.
fn read_until(disk: &Disk, is_wanted: impl Fn(Result<(), BlockError>) -> bool) -> bool {
    const MOST_READS: usize = 4000;
    const FIRST: u64 = 20;
    const COUNT: u64 = 9;
    for _ in 0..MOST_READS {
        let mut data = Sectors::new(disk, COUNT);
        let result = disk.read(FIRST, data.bytes());
        let is_right = match result {
            Ok(()) => data.find_mismatch(FIRST, |_| BACKGROUND_SEED).is_none(),
            Err(error) => error == BlockError::TimedOut || is_wanted(result),
        };
        if !is_right {
            error!("storage: a read gave {result:?} or wrong data");
            return false;
        }
        if is_wanted(result) {
            return true;
        }
        task::sleep(Duration::from_millis(10));
    }
    error!("storage: no read gave the wanted result");
    false
}
