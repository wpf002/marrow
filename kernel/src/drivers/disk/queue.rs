//! Threads that wait for the answers of one disk controller.

use super::requests::{
    Fault, MOST_SLOTS, Outcome, Recovery, RequestTable, RequestTarget, Submission,
};
use super::slot::Slot;
use crate::drivers::block::BlockError;
use crate::drivers::error::DriverError;
use crate::drivers::pci::InterruptKind;
use crate::drivers::wait::wait_for;
use crate::interrupts::InterruptLine;
use crate::log::{self, Level};
use crate::sync::SpinLock;
use crate::task::WaitQueue;
use crate::{time, warning};
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

/// How long a disk may take for a transfer. A hard disk may have to spin up first.
pub const TRANSFER_TIME_LIMIT: Duration = Duration::from_secs(30);
/// The ATA command set lets a disk take more than 30 s to write out its cache.
pub const FLUSH_TIME_LIMIT: Duration = Duration::from_secs(60);

/// What a lost interrupt costs at most, and how often a device without interrupts is asked.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// A request that a reset interrupts is repeated, which does no harm to reads and writes. This is
/// how often it may be the reason for the reset itself.
const MOST_FAILURES: usize = 2;
/// Limits the resets that others are the reason for.
const MOST_ATTEMPTS: usize = 8;
const INTERRUPT_TIME_LIMIT: Duration = Duration::from_millis(200);

/// Replaces the time limits, which are too long for a test, unless it is zero.
#[cfg(feature = "guest-tests")]
pub static TEST_TIME_LIMIT_MILLISECONDS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// A target that can be reset.
pub trait DiskHardware: RequestTarget + Send {
    /// Makes the device ready for commands, with a reset if needed. May sleep. Once this returns `Ok`, the
    /// device doesn't use any slot. After an error it isn't used again.
    fn recover(&mut self) -> Result<Recovery, DriverError>;
}

pub struct RequestQueue<Hardware: DiskHardware> {
    /// For the log.
    name: String,
    table: SpinLock<RequestTable<Hardware>>,
    free_slots: SpinLock<Vec<Slot>>,
    slot_waiters: WaitQueue,
    line: &'static InterruptLine,
}

impl<Hardware: DiskHardware> RequestQueue<Hardware> {
    pub fn new(
        name: String,
        hardware: Hardware,
        slots: Vec<Slot>,
        line: &'static InterruptLine,
    ) -> Self {
        assert!(slots.len() <= MOST_SLOTS);
        Self {
            name,
            table: SpinLock::new(RequestTable::new(hardware)),
            free_slots: SpinLock::new(slots),
            slot_waiters: WaitQueue::new(),
            line,
        }
    }

    /// See [`RequestTable::resets`].
    pub fn resets(&self) -> u32 {
        self.table.lock().resets()
    }

    /// Lends a slot to `action`, once one is free.
    pub fn with_slot(
        &self,
        action: impl FnOnce(&mut Slot) -> Result<(), BlockError>,
    ) -> Result<(), BlockError> {
        let mut free_slot = None;
        self.slot_waiters.wait_until(|| {
            if self.table.lock().has_failed() {
                return true;
            }
            free_slot = self.free_slots.lock().pop();
            free_slot.is_some()
        });
        let mut slot = free_slot.ok_or(BlockError::Unavailable)?;
        let result = action(&mut slot);
        // A failed device may still write to the slot, which is then lost.
        if !self.table.lock().has_failed() {
            self.free_slots.lock().push(slot);
        }
        self.slot_waiters.wake_one();
        result
    }

    /// Runs one command, which may use `slot`.
    pub fn run(
        &self,
        slot: &Slot,
        command: Hardware::Command,
        time_limit: Duration,
    ) -> Result<(), BlockError> {
        let mut failure_count = 0;
        for _ in 0..MOST_ATTEMPTS {
            self.submit(slot.index, command, effective_limit(time_limit))?;
            match self.wait_for_outcome(slot.index) {
                Outcome::Answered(result) => return result,
                Outcome::Interrupted(None) => {}
                Outcome::Interrupted(Some(error)) => {
                    failure_count += 1;
                    if failure_count == MOST_FAILURES {
                        return Err(error);
                    }
                }
            }
        }
        Err(BlockError::TimedOut)
    }

    fn submit(
        &self,
        slot: usize,
        command: Hardware::Command,
        time_limit: Duration,
    ) -> Result<(), BlockError> {
        let mut submission = Submission::NotNow;
        // Every wait in a recovery has a limit, so this ends.
        while submission == Submission::NotNow {
            self.line.wait_until(POLL_INTERVAL, || {
                submission = self.table.lock().submit(slot, command, time_limit, time::now());
                submission != Submission::NotNow
            });
        }
        if submission == Submission::Accepted { Ok(()) } else { Err(BlockError::Unavailable) }
    }

    /// Returns at the latest when the device has been recovered from the end of the time limit.
    fn wait_for_outcome(&self, slot: usize) -> Outcome {
        loop {
            let mut outcome = None;
            let mut needs_recovery = false;
            let has_news = self.line.wait_until(POLL_INTERVAL, || {
                let mut table = self.table.lock();
                let now = time::now();
                let others_ended = table.advance(slot, now);
                outcome = table.take_outcome(slot);
                needs_recovery = table.needs_recovery(now);
                drop(table);
                if others_ended {
                    // The device needs no interrupt for an answer that was seen before it was sent.
                    self.line.wake_waiters();
                }
                outcome.is_some() || needs_recovery
            });
            if !has_news {
                self.table.lock().check_device();
            }
            self.report_stray();
            if needs_recovery {
                self.recover();
            }
            if let Some(outcome) = outcome {
                return outcome;
            }
        }
    }

    fn report_stray(&self) {
        let stray = self.table.lock().take_stray();
        if let Some(id) = stray {
            warning!("{}: an answer to a command {id:#x} that was not sent", self.name);
        }
    }

    fn recover(&self) {
        let Some((mut hardware, fault)) = self.table.lock().begin_recovery(time::now()) else {
            return;
        };
        match fault {
            // An unreadable sector is reported to whoever wanted it.
            Fault::Command { status, .. } => log::write_to_serial(
                Level::Info,
                format_args!("{}: recovering from status {status:#x}", self.name),
            ),
            Fault::Disturbed { status, .. } => {
                warning!("{}: a transfer was disturbed, status {status:#x}", self.name);
            }
            Fault::Reconnected => warning!("{}: it was connected again, resetting it", self.name),
            Fault::Silent => warning!("{}: no answer, resetting the device", self.name),
            Fault::Dead => warning!("{}: the device has stopped, resetting it", self.name),
        }
        let result = hardware.recover();
        let mut table = self.table.lock();
        let recovered = result.ok().filter(|_| !table.is_hopeless());
        let is_usable = recovered.is_some();
        table.end_recovery(recovered.map(|recovery| (hardware, recovery)), time::now());
        drop(table);
        match result {
            Err(error) => warning!("{}: given up: {error}", self.name),
            Ok(_) if !is_usable => warning!("{}: given up: too many resets", self.name),
            Ok(_) => {}
        }
        self.line.wake_waiters();
        self.slot_waiters.wake_all();
    }
}

fn effective_limit(time_limit: Duration) -> Duration {
    #[cfg(feature = "guest-tests")]
    {
        let limit = TEST_TIME_LIMIT_MILLISECONDS.load(core::sync::atomic::Ordering::Relaxed);
        if limit != 0 {
            return Duration::from_millis(limit);
        }
    }
    time_limit
}

/// Call this after a command that must have raised an interrupt. Without interrupts, the driver
/// works, but slowly.
pub fn check_interrupts(name: &str, kind: InterruptKind, line: &InterruptLine, count_before: u64) {
    if kind == InterruptKind::None {
        log::write_to_serial(
            Level::Info,
            format_args!("{name}: no message interrupts, so it is polled"),
        );
    } else if !wait_for(INTERRUPT_TIME_LIMIT, || line.count() != count_before) {
        warning!("{name}: its interrupts don't arrive, so it is polled");
    }
}
