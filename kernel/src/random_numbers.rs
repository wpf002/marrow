//! Random numbers for programs, from a generator of their own.

use crate::arch::{hardware_random, read_time_stamp_counter};
use crate::sync::SpinLock;
use crate::{time, warning};
use chacha20::Generator;

/// How often the time stamp counter is read for the seed.
const READINGS: usize = 1024;

/// `None` until [`start`].
static GENERATOR: SpinLock<Option<Generator>> = SpinLock::new(None);

/// Must be called once, after the clocks have started and before the first program does.
pub fn start() {
    let mut generator = Generator::new(hardware_seed());
    stir_time_stamps(|reading| generator.stir(reading));
    *GENERATOR.lock() = Some(generator);
}

/// Fills the bytes with numbers that nobody can guess.
pub fn fill(bytes: &mut [u8]) {
    let mut generator = GENERATOR.lock();
    let generator = generator.as_mut().expect("the generator starts before all that use it");
    // When a program asks depends on much that others don't know.
    generator.stir(&read_time_stamp_counter().to_le_bytes());
    generator.fill(bytes);
}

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
            warning!("the CPU has no random numbers, so others might guess those of the kernel")
        }
    }
    seed
}

/// How long a read of the ACPI timer takes varies, because it is a device outside of the CPU.
pub fn stir_time_stamps(mut stir: impl FnMut(&[u8])) {
    let timer = time::reference_clock();
    for _ in 0..READINGS {
        if let Some(timer) = &timer {
            stir(&timer.read().to_le_bytes());
        }
        stir(&read_time_stamp_counter().to_le_bytes());
    }
}
