//! Where the numbers come from that others mustn't be able to guess.

use crate::arch::{hardware_random, read_time_stamp_counter};
use crate::{time, warning};
use netstack::Stack;

/// How often the time stamp counter is read for the seed.
const READINGS: usize = 1024;

/// Zeros if the CPU has no random numbers.
pub fn hardware_seed() -> [u8; 32] {
    let mut seed = [0; 32];
    match hardware_random() {
        Some(numbers) => {
            for (bytes, number) in seed.chunks_exact_mut(size_of::<u64>()).zip(numbers) {
                bytes.copy_from_slice(&number.to_le_bytes());
            }
        }
        None => {
            warning!("the CPU has no random numbers, so others might guess those of the network")
        }
    }
    seed
}

/// How long a read of the ACPI timer takes varies, because it is a device outside of the CPU.
pub fn stir_time_stamps(stack: &mut Stack) {
    let timer = time::reference_clock();
    for _ in 0..READINGS {
        if let Some(timer) = &timer {
            stack.stir(&timer.read().to_le_bytes());
        }
        stack.stir(&read_time_stamp_counter().to_le_bytes());
    }
}
