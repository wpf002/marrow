//! The CPU's own random numbers.

use core::arch::x86_64::{__cpuid, __cpuid_count, _rdrand64_step, _rdseed64_step};

/// The generator gives nothing while it is empty, which passes within microseconds.
const TRIES: usize = 1024;

/// Four random numbers from the best instruction that the CPU has and that works.
pub fn hardware_random() -> Option<[u64; 4]> {
    collect(has_rdseed(), seed_step).or_else(|| collect(has_rdrand(), random_step))
}

fn collect(is_there: bool, step: impl Fn(&mut u64) -> bool) -> Option<[u64; 4]> {
    let mut numbers = [0; 4];
    let is_complete = is_there && numbers.iter_mut().all(|number| (0..TRIES).any(|_| step(number)));
    is_complete.then_some(numbers)
}

fn has_rdseed() -> bool {
    const FEATURES_LEAF: u32 = 7;
    const RDSEED: u32 = 1 << 18;
    __cpuid(0).eax >= FEATURES_LEAF && __cpuid_count(FEATURES_LEAF, 0).ebx & RDSEED != 0
}

fn has_rdrand() -> bool {
    const RDRAND: u32 = 1 << 30;
    __cpuid(1).ecx & RDRAND != 0
}

fn seed_step(number: &mut u64) -> bool {
    // SAFETY: `hardware_random` comes here only if the CPU has the instruction.
    unsafe { _rdseed64_step(number) == 1 }
}

fn random_step(number: &mut u64) -> bool {
    // SAFETY: as in `seed_step`.
    unsafe { _rdrand64_step(number) == 1 }
}
