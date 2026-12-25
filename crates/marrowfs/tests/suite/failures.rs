//! Requests that fail, at every position of a workload.

use marrowfs::{Error, Options, Volume};

use crate::disk::{Disk, DiskError, Fault};
use crate::model::{Model, Operation, Pair, compare, mount};
use crate::random::Random;

const BLOCKS: usize = 1024;
/// The smallest there is, so blocks have to be read again and commits come in between.
const OPTIONS: Options = Options { cache_blocks: 128, is_read_only: false };
const FAULTS: [Fault; 4] = [Fault::Refused, Fault::Torn, Fault::Done, Fault::WritesLost];

/// What is on the disk before the workload.
fn prepared() -> (Disk, Model) {
    let mut pair = Pair::new(BLOCKS);
    let mut random = Random::new(5);
    pair.run(Operation::directory("/d"));
    for number in 0..40 {
        pair.run(Operation::file(&format!("/d/{number}")));
    }
    for (path, size) in [("/d/0", 60_000), ("/d/1", 50), ("/d/2", 9000)] {
        pair.run(Operation::write(path, 0, random.bytes(size)));
    }
    pair.run(Operation::write("/d/3", 1_200_000, random.bytes(60_000)));
    pair.run(Operation::Sync);
    (pair.volume.into_device(), pair.model)
}

fn workload() -> Vec<Operation> {
    let mut random = Random::new(6);
    let mut operations = vec![
        Operation::write("/d/0", 5000, random.bytes(20_000)),
        Operation::write("/d/3", 100, random.bytes(10)),
        Operation::Sync,
        Operation::remove("/d/3"),
        Operation::rename("/d/0", "/d/1"),
        Operation::truncate("/d/2"),
        Operation::directory("/e"),
        Operation::rename("/d/1", "/e/1"),
        Operation::Sync,
        Operation::file("/big"),
    ];
    for piece in 0..8 {
        operations.push(Operation::write("/big", piece * 65_536, random.bytes(65_536)));
    }
    operations.extend([
        Operation::rename("/e", "/d/e"),
        Operation::write("/d/e/1", 0, random.bytes(4096)),
        Operation::Sync,
        Operation::remove("/big"),
        Operation::Sync,
    ]);
    operations
}

/// Runs the workload once without faults and returns the number of requests.
fn count_requests(disk: &Disk) -> u64 {
    let mut volume = Volume::mount(disk.clone(), OPTIONS).unwrap();
    volume.device_mut().requests = 0;
    for operation in workload() {
        operation.apply_to_volume(&mut volume).unwrap();
    }
    volume.device_mut().requests
}

/// What is on the disk if the power goes out now and no pending write arrives.
fn durable(volume: &mut Volume<Disk>) -> Disk {
    Disk::from_bytes(volume.device_mut().durable.clone())
}

fn is_disk_error(error: Error<DiskError>) -> bool {
    matches!(error, Error::Device(_))
}

/// Runs the workload with a disk that fails for `count` requests from `first` on, and repeats what
/// failed.
fn run_with_faults(disk: &Disk, start: &Model, first: u64, count: u64, fault: Fault) -> bool {
    let mut volume = Volume::mount(disk.clone(), OPTIONS).unwrap();
    let mut model = start.clone();
    volume.device_mut().set_faults(first, count, fault);
    let mut has_failed = false;
    for operation in workload() {
        loop {
            match operation.apply_to_volume(&mut volume) {
                Ok(()) => break,
                Err(error) => {
                    assert!(is_disk_error(error), "{operation:.80?}: {error}");
                    has_failed = true;
                }
            }
            let faults = volume.device_mut().faults.take();
            compare(&mut volume, &model).unwrap();
            volume.device_mut().faults = faults;
            assert_eq!(volume.damage(), None);
        }
        operation.apply_to_model(&mut model).unwrap();
        if matches!(operation, Operation::Sync) {
            assert!(!volume.has_changes());
            let mut after_crash = mount(durable(&mut volume));
            compare(&mut after_crash, &model).unwrap();
            after_crash.check().unwrap();
        }
    }
    volume.device_mut().faults = None;
    compare(&mut volume, &model).unwrap();
    volume.check().unwrap();
    has_failed
}

#[test]
fn an_error_changes_nothing_and_no_sync_lies() {
    let (disk, model) = prepared();
    let requests = count_requests(&disk);
    assert!(requests > 30, "{requests}");
    for fault in FAULTS {
        for count in [1, 2, 5] {
            let failures = (0..requests)
                .filter(|&first| run_with_faults(&disk, &model, first, count, fault))
                .count() as u64;
            // A failed read while blocks are released, or ahead of what is needed, isn't an error.
            assert!(failures > requests * 3 / 4, "{failures} of {requests}");
        }
    }
}

#[test]
fn a_disk_that_never_works_again_gives_errors_until_the_end() {
    let (disk, start) = prepared();
    for first in 0..count_requests(&disk) {
        let mut volume = Volume::mount(disk.clone(), OPTIONS).unwrap();
        let mut model = start.clone();
        volume.device_mut().set_faults(first, u64::MAX, Fault::Refused);
        let mut committed = vec![start.clone()];
        for operation in workload() {
            let before = volume.generation();
            let result = operation.apply_to_volume(&mut volume);
            if volume.generation() != before {
                committed.push(model.clone());
            }
            match result {
                Ok(()) => operation.apply_to_model(&mut model).unwrap(),
                // Later operations miss what this one should have made.
                Err(error) => assert!(is_disk_error(error) || error == Error::NotFound),
            }
        }
        if volume.has_changes() {
            assert!(volume.sync().is_err_and(is_disk_error));
        } else {
            assert!(model == *committed.last().unwrap());
        }
        let mut after_crash = mount(durable(&mut volume));
        compare(&mut after_crash, committed.last().unwrap()).unwrap();
        volume.device_mut().faults = None;
        compare(&mut volume, &model).unwrap();
        volume.sync().unwrap();
        let mut after_repair = mount(durable(&mut volume));
        compare(&mut after_repair, &model).unwrap();
        after_repair.check().unwrap();
    }
}

#[test]
fn failures_during_the_mount_never_bring_back_an_old_state() {
    let (disk, model) = prepared();
    let mut volume = Volume::mount(disk.clone(), OPTIONS).unwrap();
    let requests = volume.device_mut().requests - disk.requests;
    for first in 0..requests {
        let mut broken = disk.clone();
        broken.set_faults(first, 1, Fault::Refused);
        match Volume::mount(broken, OPTIONS) {
            // The newer superblock is the one that can't be read, and the older is still there.
            Ok(mut volume) => {
                assert_eq!(volume.damage(), Some(Error::Device(DiskError::Failed)));
                assert!(volume.is_read_only());
                let file = Operation::file("/new").apply_to_volume(&mut volume);
                assert_eq!(file, Err(Error::ReadOnly));
                if volume.generation() == disk_generation(&disk) {
                    compare(&mut volume, &model).unwrap();
                }
            }
            Err(error) => assert!(first < 2 && is_disk_error(error), "{first}: {error}"),
        }
    }
}

fn disk_generation(disk: &Disk) -> u64 {
    mount(disk.clone()).generation()
}
