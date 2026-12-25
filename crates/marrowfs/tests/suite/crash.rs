//! Loss of power after every request of several workloads.

use marrowfs::{BLOCK_SIZE, Kind, Options, Volume};

use crate::disk::{Disk, Event, SECTOR_SIZE, Write};
use crate::image::number;
use crate::model::{Model, Operation, Pair, compare, mount};
use crate::random::Random;
use crate::stress;

const BLOCKS: usize = 1024;
const SUPERBLOCKS: [u64; 2] = [0, 256];
const SMALL_CACHE: usize = 128;
/// If there are more pending writes, only some of them are tried alone.
const MOST_SINGLE_WRITES: usize = 6;
const RANDOM_SUBSETS: usize = 3;

/// A workload that ran without failures: what the disk saw, and what each commit contained.
struct Recording {
    /// The disk before the first event.
    before: Vec<u8>,
    events: Vec<Event>,
    first_generation: u64,
    /// By generation, from the first on.
    states: Vec<Model>,
}

fn record(disk: Disk, model: Model, cache_blocks: usize, operations: &[Operation]) -> Recording {
    let options = Options { cache_blocks, is_read_only: false };
    let before = disk.bytes.clone();
    let mut disk = disk;
    disk.start_recording();
    let mut volume = Volume::mount(disk, options).unwrap();
    let first_generation = volume.generation();
    let mut states = vec![model.clone()];
    let mut model = model;
    for operation in operations {
        let state_before = model.clone();
        operation.apply_to_volume(&mut volume).unwrap();
        operation.apply_to_model(&mut model).unwrap();
        let commits = (volume.generation() - first_generation) as usize + 1;
        // An operation commits only what came before it.
        states.resize(commits, state_before);
        assert!(!matches!(operation, Operation::Sync) || states.last() == Some(&model));
    }
    let events = volume.into_device().events.unwrap();
    Recording { before, events, first_generation, states }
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
        let state = &self.states[(generation - self.first_generation) as usize];
        compare(&mut volume, state).unwrap_or_else(|error| panic!("{what}: {error}"));
        volume
    }

    /// Cuts the power after each event. `visit` gets the durable contents, the pending writes and
    /// the generations that are allowed then.
    fn cut_everywhere(&self, mut visit: impl FnMut(usize, &[u8], &[Write], &[u64])) {
        let mut durable = self.before.clone();
        let mut pending: Vec<Write> = Vec::new();
        let mut confirmed = self.first_generation;
        for position in 0..=self.events.len() {
            let in_progress = pending
                .iter()
                .filter(|write| SUPERBLOCKS.contains(&write.first_block))
                .map(|write| number(&write.data[24..]));
            let allowed: Vec<u64> = [confirmed].into_iter().chain(in_progress).collect();
            visit(position, &durable, &pending, &allowed);
            match self.events.get(position) {
                Some(Event::Write(write)) => pending.push(write.clone()),
                Some(Event::Flush) => {
                    pending.drain(..).for_each(|write| write.apply(&mut durable));
                    confirmed = *allowed.last().unwrap();
                }
                None => {}
            }
        }
    }

    fn try_all(&self) {
        let mut random = Random::new(self.events.len() as u64);
        self.cut_everywhere(|position, durable, pending, allowed| {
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
        let mut single: Vec<usize> = (0..pending.len()).collect();
        random.shuffle(&mut single);
        for &number in single.iter().take(MOST_SINGLE_WRITES) {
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
    for seed in 0..3 {
        let mut random = Random::new(100 + seed);
        let operations = random_operations(&mut Model::empty(), &mut random, 120);
        record(Disk::formatted(BLOCKS), Model::empty(), SMALL_CACHE, &operations).try_all();
    }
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
        let state = first.states[(found - first.first_generation) as usize].clone();
        let mut more = random_operations(&mut state.clone(), &mut random, 8);
        more.push(Operation::Sync);
        let mut second = record(disk, state, SMALL_CACHE, &more);
        // Until the first flush of the second run the older state is possible as well.
        let old_pending = pending.len();
        second.before = durable;
        second.events.splice(0..0, pending.into_iter().map(Event::Write));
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
    let mut disk = Disk::from_bytes(pair.volume.into_device().bytes);
    let old_generation = 2;
    disk.start_recording();
    let before = disk.bytes.clone();
    marrowfs::format(&mut disk, crate::disk::ID).unwrap();
    let recording = Recording {
        before,
        events: disk.events.take().unwrap(),
        first_generation: 0,
        states: vec![Model::empty()],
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
