//! What each interrupt vector from 32 up does. Handlers run with interrupts disabled and never log.

use crate::arch::apic;
use crate::{task, time};
use core::sync::atomic::{AtomicU64, Ordering};

/// The local APIC holds back vectors with a lower or equal upper half while one is in service.
pub const TIMER_VECTOR: u8 = 0xe0;
/// Raised by software only.
pub const RESCHEDULE_VECTOR: u8 = 0xe1;
/// For an interrupt that went away before the CPU accepted it.
pub const SPURIOUS_VECTOR: u8 = 0xff;

static SPURIOUS_COUNT: AtomicU64 = AtomicU64::new(0);
static STRAY_COUNT: AtomicU64 = AtomicU64::new(0);

/// Called by the entry code for every vector from 32 up.
pub extern "sysv64" fn dispatch(vector: u64) {
    match vector as u8 {
        TIMER_VECTOR => {
            // Comes first, because the scheduler may switch to another thread and return much
            // later. Until then, no further tick would arrive.
            apic::end_of_interrupt();
            time::count_tick();
            task::on_timer_tick();
        }
        RESCHEDULE_VECTOR => task::on_reschedule(),
        SPURIOUS_VECTOR => {
            SPURIOUS_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        stray => handle_stray(stray),
    }
}

/// Nothing raises these on purpose, but the firmware may have left one pending. Only those that
/// came through the local APIC need an end-of-interrupt. For another it would end the wrong one.
fn handle_stray(vector: u8) {
    STRAY_COUNT.fetch_add(1, Ordering::Relaxed);
    if apic::is_in_service(vector) {
        apic::end_of_interrupt();
    }
}

pub fn spurious_count() -> u64 {
    SPURIOUS_COUNT.load(Ordering::Relaxed)
}

pub fn stray_count() -> u64 {
    STRAY_COUNT.load(Ordering::Relaxed)
}
