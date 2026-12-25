//! Time since boot and the periodic timer interrupt.

pub mod calibration;
pub mod clock;
pub mod instant;
pub mod pm_timer;

pub use instant::Instant;

#[cfg(target_os = "none")]
pub use kernel_time::*;

/// The scheduler can switch threads this often.
pub const TICKS_PER_SECOND: u64 = 100;

#[cfg(target_os = "none")]
mod kernel_time {
    use super::calibration::{CalibrationError, Counters, Frequencies, calibrate};
    use super::clock::Clock;
    use super::pm_timer::{PmTimer, Register};
    use super::{Instant, TICKS_PER_SECOND};
    use crate::acpi_tables::{self, AcpiTablesError, PmTimerLocation, TableReader};
    use crate::arch::apic::{self, ApicError, LocalApic, MappedRegisters};
    use crate::interrupts::{SPURIOUS_VECTOR, TIMER_VECTOR};
    use crate::memory::{self, MemoryError};
    #[cfg(feature = "guest-tests")]
    use crate::sync::SpinLock;
    use crate::{arch, info};
    use bootinfo::MemoryRegion;
    use bootinfo::layout::DIRECT_MAP_BASE;
    use core::fmt;
    use core::sync::atomic::{AtomicU64, Ordering};

    static CLOCK: Clock = Clock::new();
    static TICKS: AtomicU64 = AtomicU64::new(0);
    #[cfg(feature = "guest-tests")]
    static REFERENCE: SpinLock<Option<PmTimerLocation>> = SpinLock::new(None);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TimeError {
        Tables(AcpiTablesError),
        Apic(ApicError),
        /// The ACPI tables and the CPU disagree.
        AddressMismatch {
            tables: u64,
            cpu: u64,
        },
        Memory(MemoryError),
        Calibration(CalibrationError),
    }

    impl fmt::Display for TimeError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Tables(error) => write!(formatter, "{error}"),
                Self::Apic(error) => write!(formatter, "{error}"),
                Self::AddressMismatch { tables, cpu } => write!(
                    formatter,
                    "the local APIC is at {tables:#x} in the ACPI tables but at {cpu:#x} in the CPU"
                ),
                Self::Memory(error) => write!(formatter, "can't map the local APIC: {error}"),
                Self::Calibration(error) => write!(formatter, "{error}"),
            }
        }
    }

    impl From<AcpiTablesError> for TimeError {
        fn from(error: AcpiTablesError) -> Self {
            Self::Tables(error)
        }
    }

    impl From<ApicError> for TimeError {
        fn from(error: ApicError) -> Self {
            Self::Apic(error)
        }
    }

    impl From<MemoryError> for TimeError {
        fn from(error: MemoryError) -> Self {
            Self::Memory(error)
        }
    }

    impl From<CalibrationError> for TimeError {
        fn from(error: CalibrationError) -> Self {
            Self::Calibration(error)
        }
    }

    /// Starts the clock and the periodic timer. Ticks arrive once interrupts are enabled.
    ///
    /// # Safety
    /// Must be called once, with interrupts disabled, after `memory::init` has accepted `regions`.
    pub unsafe fn init(root_pointer: u64, regions: &[MemoryRegion]) -> Result<(), TimeError> {
        // SAFETY: `memory::init` has checked the regions and mapped all RAM in them. Memory with
        // ACPI tables is never allocated and is mapped read-only.
        let reader = unsafe { TableReader::new(regions, DIRECT_MAP_BASE as usize) };
        let hardware = acpi_tables::find_time_hardware(reader, root_pointer)?;
        let local_apic = attach_local_apic(hardware.local_apic_address)?;
        local_apic.enable(SPURIOUS_VECTOR);

        let reference = pm_timer(hardware.pm_timer);
        #[cfg(feature = "guest-tests")]
        {
            *REFERENCE.lock() = Some(hardware.pm_timer);
        }
        let frequencies = calibrate(&CpuCounters { local_apic: &local_apic }, &reference)?;
        CLOCK.start(arch::read_time_stamp_counter(), frequencies.time_stamp);
        local_apic.start_periodic_timer(TIMER_VECTOR, frequencies.apic_counts_per_tick());
        let Frequencies { time_stamp, apic_timer } = frequencies;
        info!(
            "time stamp counter {} MHz, APIC timer {} MHz, {TICKS_PER_SECOND} ticks per second",
            Megahertz(time_stamp),
            Megahertz(apic_timer)
        );
        Ok(())
    }

    fn attach_local_apic(address: u64) -> Result<LocalApic<MappedRegisters>, TimeError> {
        let cpu = apic::physical_base()?;
        if cpu != address {
            return Err(TimeError::AddressMismatch { tables: address, cpu });
        }
        let registers = memory::map_device(address, apic::REGISTERS_SIZE)?;
        info!("local APIC at {address:#x}");
        // SAFETY: the CPU itself gave this address, and `map_device` maps for good, writable and
        // uncached.
        Ok(unsafe { apic::attach(registers) })
    }

    struct Megahertz(u64);

    impl fmt::Display for Megahertz {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            let kilohertz = self.0 / 1000;
            write!(formatter, "{}.{:03}", kilohertz / 1000, kilohertz % 1000)
        }
    }

    struct CpuCounters<'a> {
        local_apic: &'a LocalApic<MappedRegisters>,
    }

    impl Counters for CpuCounters<'_> {
        fn time_stamp(&self) -> u64 {
            arch::read_time_stamp_counter()
        }

        fn apic_timer(&self) -> u32 {
            self.local_apic.timer_count()
        }

        fn restart_apic_timer(&self) {
            self.local_apic.start_countdown();
        }
    }

    /// The timer's I/O port, as the ACPI tables give it.
    pub struct PmTimerPort(u16);

    impl Register for PmTimerPort {
        fn read(&self) -> u32 {
            // SAFETY: the tables name this port as the timer's, and reading it has no side effect.
            unsafe { arch::read_port_u32(self.0) }
        }
    }

    fn pm_timer(location: PmTimerLocation) -> PmTimer<PmTimerPort> {
        PmTimer::new(PmTimerPort(location.port), location.is_32_bit)
    }

    /// `None` until [`init`] has found it.
    #[cfg(feature = "guest-tests")]
    pub fn reference_clock() -> Option<PmTimer<PmTimerPort>> {
        REFERENCE.lock().map(pm_timer)
    }

    /// The time since [`init`]. It doesn't depend on ticks, because those merge while interrupts
    /// are disabled or the host of a virtual machine is busy. Safe in interrupt handlers.
    pub fn now() -> Instant {
        CLOCK.at(arch::read_time_stamp_counter())
    }

    /// The number of timer interrupts so far.
    pub fn ticks() -> u64 {
        TICKS.load(Ordering::Relaxed)
    }

    /// For the timer interrupt only.
    pub fn count_tick() {
        TICKS.fetch_add(1, Ordering::Relaxed);
    }
}
