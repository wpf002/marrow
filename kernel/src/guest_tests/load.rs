//! Threads and user programs that keep the machine busy while a driver is tested.

use super::user;
use crate::error;
use crate::task::{self, JoinHandle};
use abi::ExitStatus;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use usertests::{entry, fuzz, limits, registers};

const SPINNER_COUNT: usize = 2;

static IS_WANTED: AtomicBool = AtomicBool::new(false);
static HAS_FAILED: AtomicBool = AtomicBool::new(false);

/// Runs from [`Self::start`] to [`Self::stop`]. There can be only one at a time.
pub struct Load(Vec<JoinHandle>);

impl Load {
    pub fn start() -> Option<Self> {
        IS_WANTED.store(true, Ordering::Relaxed);
        HAS_FAILED.store(false, Ordering::Relaxed);
        let mut handles = Vec::new();
        for _ in 0..SPINNER_COUNT {
            handles.push(task::spawn("spinner", || {
                while IS_WANTED.load(Ordering::Relaxed) {
                    core::hint::spin_loop();
                }
            }));
        }
        handles.push(task::spawn("programs", || {
            while IS_WANTED.load(Ordering::Relaxed) {
                if !run_programs() {
                    HAS_FAILED.store(true, Ordering::Relaxed);
                    return;
                }
            }
        }));
        match handles.into_iter().collect() {
            Ok(handles) => Some(Self(handles)),
            Err(error) => {
                IS_WANTED.store(false, Ordering::Relaxed);
                error!("load: {error}");
                None
            }
        }
    }

    /// Waits for all of it to end. True if every program ended as it should.
    pub fn stop(self) -> bool {
        IS_WANTED.store(false, Ordering::Relaxed);
        self.0.into_iter().for_each(JoinHandle::join);
        !HAS_FAILED.load(Ordering::Relaxed)
    }
}

/// One that makes random calls, one that checks its registers, one with memory and one that ends
/// with an exception.
fn run_programs() -> bool {
    const SUCCESS: ExitStatus = ExitStatus::Exited(0);
    user::run_together(&[
        ("fuzz", 0x1001, ExitStatus::Exited(fuzz::EXIT_CODE)),
        ("registers", registers::ALONE | 9, SUCCESS),
        ("limits", limits::LEAVE_MEMORY, SUCCESS),
        ("entry", entry::SINGLE_STEP, user::DEBUG),
    ])
}
