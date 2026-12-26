//! Loss of power after every request of several workloads.

use std::collections::BTreeMap;

use marrowfs::{BLOCK_SIZE, Error, Kind, Options, Volume};

use crate::disk::{Disk, Event, Fault, SECTOR_SIZE, Write};
use crate::first_version;
use crate::image::number;
use crate::model::{Model, Operation, Pair, compare, mount};
use crate::random::Random;
use crate::stress;

const BLOCKS: usize = 1024;
const SUPERBLOCKS: [u64; 2] = [0, 256];
const SMALL_CACHE: usize = 128;
const RANDOM_SUBSETS: usize = 5;

/// What the disk saw while a workload ran, and what each commit contained.
struct Recording {
    /// The disk before the first event.
    before: Vec<u8>,
    events: Vec<Event>,
    first_generation: u64,
    /// By generation. Those whose superblock was never written are missing.
    states: BTreeMap<u64, Model>,
    /// Numbers of events after which a `sync` returned, with the generation it confirmed.
    synced: Vec<(usize, u64)>,
}

/// Runs operations until each one succeeds. The faults, if there are any, end at some point. Only a
/// failed `sync` isn't repeated, unless it is the last operation, so changes meet a commit in doubt.
fn record(
    mut disk: Disk,
    mut model: Model,
    cache_blocks: usize,
    operations: &[Operation],
) -> Recording {
    let options = Options { cache_blocks, is_read_only: false };
    let before = disk.bytes.clone();
    disk.start_recording();
    let mut volume = Volume::mount(disk, options).unwrap();
    let first_generation = volume.generation();
    let mut recording = Recording {
        before,
        events: Vec::new(),
        first_generation,
        states: BTreeMap::from([(first_generation, model.clone())]),
        synced: Vec::new(),
    };
    for (number, operation) in operations.iter().enumerate() {
        let is_sync = matches!(operation, Operation::Sync);
        let is_repeated = !is_sync || number + 1 == operations.len();
        let mut result = operation.apply_to_volume(&mut volume);
        while let Err(error) = result {
            assert!(matches!(error, Error::Device(_)), "{operation:.80?}: {error}");
            if !is_repeated {
                break;
            }
            result = operation.apply_to_volume(&mut volume);
        }
        // An operation commits only what came before it, however often it is repeated.
        let events = volume.device_mut().events.as_mut().unwrap();
        for event in events.iter() {
            if let Event::Write(write) = event
                && let Some(generation) = superblock_generation(write)
            {
                let state = recording.states.entry(generation).or_insert_with(|| model.clone());
                assert!(*state == model, "generation {generation} has two states");
            }
        }
        recording.events.append(events);
        operation.apply_to_model(&mut model).unwrap();
        if is_sync && result.is_ok() {
            recording.synced.push((recording.events.len(), volume.generation()));
            assert!(recording.states[&volume.generation()] == model);
        }
    }
    recording
}

/// The generation of a write that is a whole superblock, or a part of one with the number.
fn superblock_generation(write: &Write) -> Option<u64> {
    let is_superblock = SUPERBLOCKS.contains(&write.first_block);
    is_superblock.then(|| number(&write.data[24..]))
}

impl Recording {
    /// Mounts what a crash has left and expects one of the generations with all it contained.
    fn expect(&self, bytes: Vec<u8>, allowed: &[u64], what: &str) -> Volume<Disk> {
        let mut volume = Volume::mount(Disk::from_bytes(bytes), Options::default())
            .unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(volume.damage(), None, "{what}");
        let generation = volume.generation();
        assert!(allowed.contains(&generation), "{what}: generation {generation} of {allowed:?}");
        volume.check().unwrap_or_else(|error| panic!("{what}: {error}"));
        compare(&mut volume, &self.states[&generation])
            .unwrap_or_else(|error| panic!("{what}: {error}"));
        volume
    }

    /// Cuts the power after each event. `visit` gets the durable contents, the pending writes and
    /// the generations that are allowed then.
    fn cut_everywhere(&self, mut visit: impl FnMut(usize, &[u8], &[Write], &[u64])) {
        let mut durable = self.before.clone();
        let mut pending: Vec<Write> = Vec::new();
        // More than one if the disk failed and nobody knows which superblock it has.
        let mut possible = vec![self.first_generation];
        for position in 0..=self.events.len() {
            if let Some(&(_, generation)) = self.synced.iter().find(|sync| sync.0 == position) {
                assert_eq!(possible, [generation], "a sync has returned too early");
                assert!(!pending.iter().any(|write| superblock_generation(write).is_some()));
            }
            let mut allowed = possible.clone();
            allowed.extend(pending.iter().filter_map(superblock_generation));
            visit(position, &durable, &pending, &allowed);
            match self.events.get(position) {
                Some(Event::Write(write)) => pending.push(write.clone()),
                Some(Event::Flush) => {
                    let whole = |write: &&Write| write.data.len() == BLOCK_SIZE;
                    let mut superblocks =
                        pending.iter().filter(whole).filter_map(superblock_generation);
                    if let Some(generation) = superblocks.next_back() {
                        possible = vec![generation];
                    }
                    pending.drain(..).for_each(|write| write.apply(&mut durable));
                }
                Some(Event::Lost(survivors)) => {
                    possible = allowed;
                    pending.clear();
                    survivors.iter().for_each(|write| write.apply(&mut durable));
                }
                None => {}
            }
        }
    }

    fn try_all(&self) {
        self.try_from(0);
    }

    fn try_from(&self, first_position: usize) {
        let mut random = Random::new(self.events.len() as u64);
        self.cut_everywhere(|position, durable, pending, allowed| {
            if position < first_position {
                return;
            }
            for (variant, bytes) in outcomes(durable, pending, &mut random) {
                self.expect(bytes, allowed, &format!("after event {position}, {variant}"));
            }
        });
    }
}

fn with(durable: &[u8], writes: impl Iterator<Item = Write>) -> Vec<u8> {
    let mut bytes = durable.to_vec();
    writes.for_each(|write| write.apply(&mut bytes));
    bytes
}

/// What the disk can hold after a loss of power.
fn outcomes(durable: &[u8], pending: &[Write], random: &mut Random) -> Vec<(String, Vec<u8>)> {
    let mut outcomes = vec![("no pending write".to_owned(), durable.to_vec())];
    let Some(last) = pending.last() else { return outcomes };
    outcomes.push(("all pending writes".to_owned(), with(durable, pending.iter().cloned())));
    if pending.len() > 1 {
        for number in 0..pending.len() {
            outcomes.push((
                format!("only {number}"),
                with(durable, [pending[number].clone()].into_iter()),
            ));
            let others = pending.iter().enumerate().filter(|&(other, _)| other != number);
            let others = others.map(|(_, write)| write.clone());
            outcomes.push((format!("all but {number}"), with(durable, others)));
        }
        for _ in 0..RANDOM_SUBSETS {
            let mut subset: Vec<Write> =
                pending.iter().filter(|_| random.one_in(2)).cloned().collect();
            random.shuffle(&mut subset);
            outcomes.push(("a random subset".to_owned(), with(durable, subset.into_iter())));
        }
    }
    let sectors = 1 + random.index(last.data.len() / SECTOR_SIZE - 1);
    for (text, earlier) in [("alone", &[][..]), ("last", &pending[..pending.len() - 1])] {
        let mut bytes = with(durable, earlier.iter().cloned());
        last.apply_sectors(&mut bytes, sectors);
        outcomes.push((format!("torn after {sectors} sectors, {text}"), bytes));
    }
    outcomes
}

fn data(seed: u64, length: usize) -> Vec<u8> {
    Random::new(seed).bytes(length)
}

#[test]
fn small_files_and_directories_survive() {
    let mut operations = Vec::new();
    for round in 0..4 {
        let path = |name: &str| format!("/{round}{name}");
        operations.extend([
            Operation::directory(&path("")),
            Operation::file(&path("/a")),
            Operation::write(&path("/a"), 0, data(round, 100)),
            Operation::Sync,
            Operation::write(&path("/a"), 50, data(round, 5000)),
            Operation::file(&path("/b")),
            Operation::write(&path("/b"), 4096, data(round, 4096)),
            Operation::Sync,
            Operation::rename(&path("/a"), &path("/b")),
            Operation::Sync,
            Operation::rename(&path(""), &path("moved")),
            Operation::truncate(&path("moved/b")),
            Operation::write(&path("moved/b"), 10, "new"),
            Operation::Sync,
        ]);
        if round > 0 {
            operations.push(Operation::remove(&format!("/{}moved/b", round - 1)));
            operations.push(Operation::remove(&format!("/{}moved", round - 1)));
            operations.push(Operation::Sync);
        }
    }
    record(Disk::formatted(BLOCKS), Model::empty(), SMALL_CACHE, &operations).try_all();
}

/// Its first commit also changes the version.
#[test]
fn a_volume_of_the_first_version_survives() {
    let operations = [
        Operation::file("/new"),
        Operation::write("/new", 0, data(1, 5000)),
        Operation::Sync,
        Operation::write("/many/39", 1, data(2, 9000)),
        Operation::remove("/text"),
        Operation::Sync,
    ];
    let recording = record(first_version::disk(), first_version::model(), SMALL_CACHE, &operations);
    assert_eq!(recording.synced.len(), 2);
    recording.try_all();
}

#[test]
fn large_files_and_trees_of_all_heights_survive() {
    let mut operations = vec![Operation::file("/large"), Operation::file("/holes")];
    for piece in 0..20 {
        operations.push(Operation::write("/large", piece * 65_536, data(piece, 65_536)));
    }
    operations.push(Operation::Sync);
    for shift in [12, 20, 28, 36] {
        operations.push(Operation::write("/holes", (1 << shift) - 100, data(shift, 9000)));
        operations.push(Operation::write("/large", 1 << (shift / 2), data(shift, 30_000)));
        operations.push(Operation::Sync);
    }
    operations.extend([
        Operation::truncate("/large"),
        Operation::write("/holes", 0, data(1, 65_536)),
        Operation::Sync,
        Operation::remove("/holes"),
        Operation::remove("/large"),
        Operation::Sync,
    ]);
    record(Disk::formatted(BLOCKS), Model::empty(), SMALL_CACHE, &operations).try_all();
}

#[test]
fn a_nearly_full_volume_survives() {
    let mut pair = Pair::new(BLOCKS);
    pair.run(Operation::file("/full"));
    for piece in 0..52 {
        pair.run(Operation::write("/full", piece * 65_536, data(piece, 65_536)));
    }
    pair.run(Operation::Sync);
    assert!(pair.volume.free_blocks() < 200);
    let mut operations = Vec::new();
    for round in 0..12 {
        operations.push(Operation::write("/full", round * 200_000, data(round, 60_000)));
        operations.push(Operation::file(&format!("/{round}")));
    }
    operations.push(Operation::Sync);
    record(pair.volume.into_device(), pair.model, SMALL_CACHE, &operations).try_all();
}

#[test]
fn growing_and_shrinking_inode_tables_survive() {
    let mut operations = Vec::new();
    for number in 0..70 {
        operations.push(Operation::file(&format!("/{number}")));
        if number % 9 == 0 {
            operations.push(Operation::Sync);
        }
    }
    for number in 0..70 {
        operations.push(Operation::remove(&format!("/{number}")));
        if number % 23 == 22 {
            operations.push(Operation::Sync);
        }
    }
    operations.push(Operation::Sync);
    record(Disk::formatted(BLOCKS), Model::empty(), SMALL_CACHE, &operations).try_all();
}

/// Random operations that succeed on the model.
fn random_operations(model: &mut Model, random: &mut Random, count: usize) -> Vec<Operation> {
    let mut operations = Vec::new();
    while operations.len() < count {
        let operation = stress::operation(model, random);
        let mut changed = model.clone();
        // Data past this size could fill the volume.
        let is_large = matches!(&operation, Operation::Write(_, offset, _) if *offset > 300_000);
        if !is_large && operation.apply_to_model(&mut changed).is_ok() {
            *model = changed;
            operations.push(operation);
        }
    }
    operations
}

#[test]
fn random_workloads_survive() {
    for seed in 0..8 {
        let mut random = Random::new(100 + seed);
        let operations = random_operations(&mut Model::empty(), &mut random, 120);
        record(Disk::formatted(BLOCKS), Model::empty(), SMALL_CACHE, &operations).try_all();
    }
}

/// First the disk fails, and then the power, at any moment after that.
fn crash_after_each_fault(prepared: Pair, operations: &[Operation]) {
    let model = prepared.model;
    let disk = prepared.volume.into_device();
    let requests = {
        let mut volume = mount(disk.clone());
        for operation in operations {
            operation.apply_to_volume(&mut volume).unwrap();
        }
        volume.device_mut().requests - disk.requests
    };
    for fault in [Fault::Refused, Fault::Torn, Fault::Done, Fault::WritesLost] {
        for first in 0..requests {
            for count in [1, 2, 6] {
                let mut disk = disk.clone();
                disk.set_faults(first, count, fault);
                // The mount itself needs some requests to succeed.
                let Ok(volume) = Volume::mount(disk.clone(), Options::default()) else { continue };
                if volume.damage().is_none() {
                    let recording = record(disk, model.clone(), SMALL_CACHE, operations);
                    recording.try_from(first.saturating_sub(6) as usize);
                }
            }
        }
    }
}

#[test]
fn a_crash_after_a_failed_commit_survives() {
    let mut pair = Pair::new(BLOCKS);
    pair.run(Operation::file("/old"));
    pair.run(Operation::write("/old", 0, data(1, 30_000)));
    pair.run(Operation::Sync);
    let operations = [
        Operation::write("/old", 9000, data(2, 5000)),
        Operation::Sync,
        Operation::file("/new"),
        Operation::write("/new", 0, data(3, 65_536)),
        Operation::Sync,
        Operation::rename("/new", "/old"),
        Operation::write("/old", 4096, data(4, 8192)),
        Operation::Sync,
        Operation::remove("/old"),
        Operation::Sync,
    ];
    crash_after_each_fault(pair, &operations);
}

/// The blocks that a failed commit would have released lie where the next changes look for space.
#[test]
fn a_failed_commit_releases_no_blocks() {
    const PIECE: usize = 65_536;
    let mut pair = Pair::new(BLOCKS);
    for path in ["/gap", "/kept"] {
        pair.run(Operation::file(path));
        pair.run(Operation::write(path, 0, data(1, PIECE)));
        pair.run(Operation::Sync);
    }
    pair.run(Operation::remove("/gap"));
    pair.run(Operation::Sync);
    let operations = [
        Operation::write("/kept", 0, data(2, PIECE)),
        Operation::Sync,
        Operation::file("/new"),
        Operation::write("/new", 0, data(3, PIECE)),
        Operation::Sync,
    ];
    crash_after_each_fault(pair, &operations);
}

/// The power fails, comes back before the disk has lost its cache, and fails again after more work.
/// So the superblock that the second mount finds may not be durable yet.
#[test]
fn a_second_crash_after_a_warm_restart_survives() {
    let mut random = Random::new(200);
    let mut model = Model::empty();
    let mut operations = Vec::new();
    for _ in 0..12 {
        operations.extend(random_operations(&mut model, &mut random, 8));
        operations.push(Operation::Sync);
    }
    let first = record(Disk::formatted(BLOCKS), Model::empty(), SMALL_CACHE, &operations);
    let mut cuts = Vec::new();
    first.cut_everywhere(|position, durable, pending, allowed| {
        let has_superblock = pending.iter().any(|write| SUPERBLOCKS.contains(&write.first_block));
        if has_superblock || position % 5 == 0 {
            cuts.push((durable.to_vec(), pending.to_vec(), allowed.to_vec()));
        }
    });
    assert!(cuts.len() > 10);
    for (durable, pending, allowed) in cuts {
        let mut disk = Disk::from_bytes(durable.clone());
        for write in &pending {
            write.apply(&mut disk.bytes);
        }
        disk.pending = pending.clone();
        let found = first.expect(disk.bytes.clone(), &allowed, "warm restart").generation();
        let state = first.states[&found].clone();
        let mut more = random_operations(&mut state.clone(), &mut random, 8);
        more.push(Operation::Sync);
        let mut second = record(disk, state, SMALL_CACHE, &more);
        // Until the first flush of the second run the older state is possible as well.
        let old_pending = pending.len();
        second.before = durable;
        second.events.splice(0..0, pending.into_iter().map(Event::Write));
        second.synced.iter_mut().for_each(|sync| sync.0 += old_pending);
        assert!(matches!(second.events[old_pending], Event::Flush), "no flush at the mount");
        let mut random = Random::new(found);
        second.cut_everywhere(|position, durable, pending, allowed| {
            if position <= old_pending {
                return;
            }
            let mut allowed = allowed.to_vec();
            allowed.retain(|&generation| generation >= found);
            for (variant, bytes) in outcomes(durable, pending, &mut random) {
                second.expect(bytes, &allowed, &format!("second run, {position}, {variant}"));
            }
        });
    }
}

#[test]
fn a_crash_during_the_format_leaves_no_part_of_the_old_volume() {
    let mut pair = Pair::new(BLOCKS);
    pair.run(Operation::Create("/old".to_owned(), Kind::File));
    pair.run(Operation::write("/old", 0, data(1, 60_000)));
    pair.run(Operation::Sync);
    pair.run(Operation::write("/old", 0, data(2, 60_000)));
    pair.run(Operation::Sync);
    crash_during_format(pair.volume.into_device().bytes, 2);
    // Here no block can look right because it was right before.
    crash_during_format(vec![0xa5; BLOCKS * BLOCK_SIZE], 0);
}

fn crash_during_format(before: Vec<u8>, old_generation: u64) {
    let mut disk = Disk::from_bytes(before.clone());
    disk.start_recording();
    marrowfs::format(&mut disk, crate::disk::ID).unwrap();
    let recording = Recording {
        before,
        events: disk.events.take().unwrap(),
        first_generation: 0,
        states: BTreeMap::from([(0, Model::empty())]),
        synced: Vec::new(),
    };
    let mut random = Random::new(9);
    let last = recording.events.len();
    recording.cut_everywhere(|position, durable, pending, _| {
        for (variant, bytes) in outcomes(durable, pending, &mut random) {
            assert_eq!(bytes.len(), BLOCKS * BLOCK_SIZE);
            match Volume::mount(Disk::from_bytes(bytes), Options::default()) {
                Ok(mut volume) if volume.generation() == 0 => {
                    compare(&mut volume, &Model::empty()).unwrap();
                }
                // Up to the first flush the old volume can still be there, whole.
                Ok(mut volume) => {
                    assert!(position <= 2 && volume.generation() <= old_generation, "{variant}");
                    volume.check().unwrap();
                }
                Err(_) => assert!(position < last, "{variant}"),
            }
        }
    });
    assert_eq!(mount(disk).generation(), 0);
}
