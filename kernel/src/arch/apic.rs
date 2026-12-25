//! Driver for the CPU's local APIC, which delivers interrupts and has a timer.

use core::fmt;

#[cfg(target_os = "none")]
pub use mapped::*;

/// Access to the 32-bit registers of one local APIC by their byte offset.
pub trait Registers {
    fn read(&self, offset: usize) -> u32;
    fn write(&self, offset: usize, value: u32);
}

/// Bytes from the first register to the end of the last.
pub const REGISTERS_SIZE: u64 = 0x400;

const VERSION: usize = 0x30;
const TASK_PRIORITY: usize = 0x80;
const END_OF_INTERRUPT: usize = 0xb0;
const SPURIOUS_INTERRUPT: usize = 0xf0;
/// The first of eight registers with 32 vectors each, 16 bytes apart.
const IN_SERVICE: usize = 0x100;
const ERROR_STATUS: usize = 0x280;
const INTERRUPT_COMMAND_LOW: usize = 0x300;
const TIMER_ENTRY: usize = 0x320;
const THERMAL_ENTRY: usize = 0x330;
const PERFORMANCE_ENTRY: usize = 0x340;
const LINT0_ENTRY: usize = 0x350;
const ERROR_ENTRY: usize = 0x370;
const MACHINE_CHECK_ENTRY: usize = 0x2f0;
const INITIAL_COUNT: usize = 0x380;
const CURRENT_COUNT: usize = 0x390;
const DIVIDE_CONFIGURATION: usize = 0x3e0;

const SOFTWARE_ENABLE: u32 = 1 << 8;
/// In local vector table entries.
const MASKED: u32 = 1 << 16;
const PERIODIC: u32 = 1 << 17;
/// In the interrupt command register, together with fixed delivery.
const SEND_TO_SELF: u32 = 1 << 18;
const LEVEL_ASSERT: u32 = 1 << 14;
const DELIVERY_PENDING: u32 = 1 << 12;
/// Divides the timer's input clock by [`TIMER_DIVISOR`].
const DIVIDE_BY_16: u32 = 0b0011;
pub const TIMER_DIVISOR: u64 = 16;
const REGISTER_SPACING: usize = 16;

/// Sending to the own CPU takes a few cycles.
const SEND_POLL_LIMIT: u32 = 100_000;

/// Entries that not every local APIC has, each with the highest entry number that the version
/// register must report at least.
const OPTIONAL_ENTRIES: [(usize, u32); 3] =
    [(PERFORMANCE_ENTRY, 4), (THERMAL_ENTRY, 5), (MACHINE_CHECK_ENTRY, 6)];

/// Why the local APIC can't be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApicError {
    Missing,
    Disabled,
    X2ApicActive,
}

impl fmt::Display for ApicError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Missing => "the CPU has no local APIC",
            Self::Disabled => "the firmware disabled the local APIC",
            Self::X2ApicActive => "the local APIC is in x2APIC mode, which is not supported",
        })
    }
}

/// Returns the physical address of the registers from the value of `IA32_APIC_BASE`.
pub fn decode_base(value: u64) -> Result<u64, ApicError> {
    const X2APIC_MODE: u64 = 1 << 10;
    const ENABLED: u64 = 1 << 11;
    const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
    if value & ENABLED == 0 {
        Err(ApicError::Disabled)
    } else if value & X2APIC_MODE != 0 {
        Err(ApicError::X2ApicActive)
    } else {
        Ok(value & ADDRESS_MASK)
    }
}

pub struct LocalApic<R> {
    registers: R,
}

impl<R: Registers> LocalApic<R> {
    pub const fn new(registers: R) -> Self {
        Self { registers }
    }

    /// Accepts interrupts of every priority and masks all local sources but LINT1. That one
    /// carries NMIs and stays as the firmware set it.
    pub fn enable(&self, spurious_vector: u8) {
        const HIGHEST_ENTRY_SHIFT: u32 = 16;
        // Comes first, because a disabled local APIC doesn't take over all changes to entries.
        self.registers.write(SPURIOUS_INTERRUPT, SOFTWARE_ENABLE | u32::from(spurious_vector));
        for entry in [LINT0_ENTRY, TIMER_ENTRY, ERROR_ENTRY] {
            self.mask(entry);
        }
        let highest_entry = self.registers.read(VERSION) >> HIGHEST_ENTRY_SHIFT & 0xff;
        for (entry, required) in OPTIONAL_ENTRIES {
            if highest_entry >= required {
                self.mask(entry);
            }
        }
        self.registers.write(ERROR_STATUS, 0);
        self.registers.write(TASK_PRIORITY, 0);
    }

    fn mask(&self, entry: usize) {
        self.registers.write(entry, self.registers.read(entry) | MASKED);
    }

    /// Lets the timer count down once from the highest value without an interrupt.
    pub fn start_countdown(&self) {
        self.registers.write(TIMER_ENTRY, MASKED);
        self.registers.write(DIVIDE_CONFIGURATION, DIVIDE_BY_16);
        self.registers.write(INITIAL_COUNT, u32::MAX);
    }

    pub fn timer_count(&self) -> u32 {
        self.registers.read(CURRENT_COUNT)
    }

    /// Raises `vector` every `period` counts of the timer.
    pub fn start_periodic_timer(&self, vector: u8, period: u32) {
        self.registers.write(TIMER_ENTRY, PERIODIC | u32::from(vector));
        self.registers.write(DIVIDE_CONFIGURATION, DIVIDE_BY_16);
        self.registers.write(INITIAL_COUNT, period);
    }

    /// Ends the interrupt with the highest vector that is in service.
    pub fn end_of_interrupt(&self) {
        self.registers.write(END_OF_INTERRUPT, 0);
    }

    /// True from the moment the CPU accepts an interrupt from the local APIC until its end.
    pub fn is_in_service(&self, vector: u8) -> bool {
        let vector = usize::from(vector);
        let vectors = self.registers.read(IN_SERVICE + vector / 32 * REGISTER_SPACING);
        vectors & 1 << (vector % 32) != 0
    }

    /// Sends an interrupt to this CPU. Returns false if the local APIC doesn't send it in time.
    pub fn send_to_self(&self, vector: u8) -> bool {
        let command = SEND_TO_SELF | LEVEL_ASSERT | u32::from(vector);
        self.registers.write(INTERRUPT_COMMAND_LOW, command);
        (0..SEND_POLL_LIMIT)
            .any(|_| self.registers.read(INTERRUPT_COMMAND_LOW) & DELIVERY_PENDING == 0)
    }
}

/// The local APIC of the CPU that the kernel runs on.
#[cfg(target_os = "none")]
mod mapped {
    use super::{ApicError, LocalApic, Registers, decode_base};
    use crate::arch::mmu::read_model_specific_register;
    use core::arch::x86_64::__cpuid;
    use core::ptr::with_exposed_provenance_mut;
    use core::sync::atomic::{AtomicU64, Ordering};

    /// Zero until [`attach`] has run.
    static REGISTERS: AtomicU64 = AtomicU64::new(0);

    pub struct MappedRegisters {
        base: *mut u32,
    }

    impl MappedRegisters {
        fn register(&self, offset: usize) -> *mut u32 {
            self.base.wrapping_byte_add(offset)
        }
    }

    impl Registers for MappedRegisters {
        fn read(&self, offset: usize) -> u32 {
            // SAFETY: `attach` got the address of the mapped registers, and `LocalApic` uses only
            // aligned offsets of registers in that range.
            unsafe { self.register(offset).read_volatile() }
        }

        fn write(&self, offset: usize, value: u32) {
            // SAFETY: as for `read`. The commands that `LocalApic` gives don't access memory.
            unsafe { self.register(offset).write_volatile(value) }
        }
    }

    /// The physical address of the registers according to the CPU.
    pub fn physical_base() -> Result<u64, ApicError> {
        const FEATURE_LEAF: u32 = 1;
        /// In `edx`.
        const FEATURE_APIC: u32 = 1 << 9;
        const IA32_APIC_BASE: u32 = 0x1b;
        if __cpuid(FEATURE_LEAF).edx & FEATURE_APIC == 0 {
            return Err(ApicError::Missing);
        }
        // SAFETY: every CPU with a local APIC and long mode has this register.
        decode_base(unsafe { read_model_specific_register(IA32_APIC_BASE) })
    }

    /// Returns the local APIC and makes it available to [`current`].
    ///
    /// # Safety
    /// `registers` must be the address where the registers of this CPU's local APIC are mapped,
    /// writable and uncached, for good.
    pub unsafe fn attach(registers: u64) -> LocalApic<MappedRegisters> {
        REGISTERS.store(registers, Ordering::Release);
        local_apic_at(registers)
    }

    fn local_apic_at(registers: u64) -> LocalApic<MappedRegisters> {
        LocalApic::new(MappedRegisters { base: with_exposed_provenance_mut(registers as usize) })
    }

    /// `None` until [`attach`] has run.
    pub fn current() -> Option<LocalApic<MappedRegisters>> {
        let registers = REGISTERS.load(Ordering::Acquire);
        (registers != 0).then(|| local_apic_at(registers))
    }

    pub fn end_of_interrupt() {
        if let Some(apic) = current() {
            apic.end_of_interrupt();
        }
    }

    pub fn is_in_service(vector: u8) -> bool {
        current().is_some_and(|apic| apic.is_in_service(vector))
    }
}
