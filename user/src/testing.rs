//! What several test programs need.

use crate::random::Random;
use crate::system;
use abi::layout::PAGE_SIZE;
use core::arch::x86_64::__cpuid;
use core::ptr;

/// Decides between the rules of the two vendors where they differ.
pub fn is_amd_cpu() -> bool {
    const VENDOR_START: u32 = u32::from_le_bytes(*b"Auth");
    __cpuid(0).ebx == VENDOR_START
}

/// New memory that is never given back.
pub fn map_buffer(byte_length: usize) -> &'static mut [u8] {
    let start = system::map(byte_length as u64).expect("the memory is within the quota");
    // SAFETY: the memory is new, zeroed and at least that long, and nothing else knows of it.
    unsafe { core::slice::from_raw_parts_mut(start, byte_length) }
}

/// Mapped memory full of numbers that depend on a seed.
pub struct Pattern {
    memory: *mut u64,
    word_count: usize,
    seed: u64,
}

impl Pattern {
    pub fn map(page_count: u64, seed: u64) -> Self {
        let byte_length = page_count * PAGE_SIZE;
        let memory =
            system::map(byte_length).expect("the memory is within the quota").cast::<u64>();
        let word_count = byte_length as usize / size_of::<u64>();
        let mut random = Random::new(seed);
        for index in 0..word_count {
            // SAFETY: the word lies in the new memory. Volatile, since only the kernel could read
            // it or change it behind the compiler's back.
            unsafe { ptr::write_volatile(memory.add(index), random.next()) };
        }
        Self { memory, word_count, seed }
    }

    pub fn address(&self) -> u64 {
        self.memory as u64
    }

    pub fn check(&self) {
        let mut random = Random::new(self.seed);
        for index in 0..self.word_count {
            // SAFETY: as in `map`.
            let word = unsafe { ptr::read_volatile(self.memory.add(index)) };
            assert_eq!(word, random.next(), "word {index} at {:p} has changed", self.memory);
        }
    }
}
