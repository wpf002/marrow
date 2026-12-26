//! Connects the protocols of `netstack` to the network card, to threads and to the system calls.
//!
//! The stack lies behind one lock, which is held for one frame or one copy. Whoever changes it wakes
//! those who wait for the changed sockets after giving the lock back.

mod references;
pub mod sockets;
mod threads;

use crate::drivers::network::NetworkDevice;
use crate::drivers::registry::network_devices;
use crate::sync::SpinLock;
use crate::time::{self, Instant};
use crate::{error, info, random_numbers};
use abi::{Error, RawNetworkConfiguration, RawNetworkStatus};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::time::Duration;
use netstack::Stack;

/// `None` until [`start`].
static STACK: SpinLock<Option<Stack>> = SpinLock::new(None);

/// Must be called once, after the drivers have started and before the first program does.
///
/// Uses the first of the cards.
pub fn start(cards: Vec<Arc<dyn NetworkDevice>>) {
    let mut cards = cards.into_iter();
    let card = cards.next();
    let mut stack = Stack::new(random_numbers::hardware_seed());
    random_numbers::stir_time_stamps(|reading| stack.stir(reading));
    if let Some(card) = &card {
        stack.attach_card(card.mac_address().0);
        stack.stir(&card.mac_address().0);
    }
    *STACK.lock() = Some(stack);
    for unused in cards {
        info!("{}: not used, because there is another network card", unused.name());
    }
    if let Err(error) = threads::start(card) {
        error!("the network doesn't work: {error}");
    }
}

fn now() -> Duration {
    time::now().duration_since(Instant::from_nanoseconds(0))
}

/// Looks at the stack without changing it. Usable as the condition of a wait.
fn look<Value>(action: impl FnOnce(&Stack) -> Value) -> Value {
    action(STACK.lock().as_ref().expect("the network starts before all that use it"))
}

/// Changes the stack and tells everybody whom that concerns.
fn change<Value>(action: impl FnOnce(&mut Stack, Duration) -> Value) -> Value {
    let (value, deadline) = change_as_sender(action);
    threads::expect_work_at(deadline);
    value
}

/// As [`change`], for the sender. It looks for work itself before it sleeps, and would never sleep if
/// its own changes woke it. Also returns when the stack has work next.
fn change_as_sender<Value>(
    action: impl FnOnce(&mut Stack, Duration) -> Value,
) -> (Value, Option<Duration>) {
    let now = now();
    let (value, changes, deadline) = {
        let mut stack = STACK.lock();
        let stack = stack.as_mut().expect("the network starts before all that use it");
        let value = action(stack, now);
        (value, stack.take_changes(), stack.next_deadline(now))
    };
    if !changes.is_empty() {
        sockets::wake(&changes);
    }
    (value, deadline)
}

/// As [`abi::Call::NetworkStatus`].
pub fn status() -> RawNetworkStatus {
    let now = now();
    let mut status = look(|stack| stack.status(now));
    if let Some(card) = network_devices().first() {
        let counters = card.counters();
        status.dropped += counters.dropped + counters.malformed;
    }
    status
}

/// As [`abi::Call::ConfigureNetwork`].
pub fn configure(configuration: &RawNetworkConfiguration) -> Result<(), Error> {
    change(|stack, now| stack.configure(configuration, now))?;
    threads::wake_sender();
    Ok(())
}
