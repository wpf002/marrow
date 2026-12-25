//! The ACPI power management timer, whose frequency is fixed by the standard.

/// Access to the timer's one register.
pub trait Register {
    fn read(&self) -> u32;
}

pub const FREQUENCY: u64 = 3_579_545;

/// The timer counts every 280 ns, so a working one never shows the same value for this many reads.
/// They bound every wait.
const STUCK_READS: u32 = 100_000;

/// The timer is missing or has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stuck;

pub struct PmTimer<R> {
    register: R,
    /// The bits that count. Higher ones are undefined in a 24-bit timer.
    mask: u32,
}

impl<R: Register> PmTimer<R> {
    pub const fn new(register: R, is_32_bit: bool) -> Self {
        const MASK_24_BIT: u32 = (1 << 24) - 1;
        Self { register, mask: if is_32_bit { u32::MAX } else { MASK_24_BIT } }
    }

    pub fn read(&self) -> u32 {
        self.register.read() & self.mask
    }

    /// Counts between two readings, right if the timer went round less than once in between.
    pub const fn elapsed(&self, start: u32, end: u32) -> u32 {
        end.wrapping_sub(start) & self.mask
    }

    /// Waits until at least `counts` have passed since the reading `start` and returns how many
    /// have. Works for longer times than the timer takes to go round, about 5 s with 24 bits.
    pub fn wait(&self, start: u32, counts: u64) -> Result<u64, Stuck> {
        let mut previous = start;
        let mut passed = 0;
        let mut unchanged_reads = 0;
        while passed < counts {
            let current = self.read();
            if current == previous {
                unchanged_reads += 1;
                if unchanged_reads == STUCK_READS {
                    return Err(Stuck);
                }
            } else {
                unchanged_reads = 0;
                passed += u64::from(self.elapsed(previous, current));
                previous = current;
            }
        }
        Ok(passed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Advances by a fixed step on every read and stops at a limit.
    struct FakeRegister {
        value: Cell<u32>,
        step: u32,
        reads: Cell<u32>,
        reads_until_stop: u32,
    }

    impl Register for &FakeRegister {
        fn read(&self) -> u32 {
            let value = self.value.get();
            if self.reads.get() < self.reads_until_stop {
                self.value.set(value.wrapping_add(self.step));
            }
            self.reads.set(self.reads.get() + 1);
            value
        }
    }

    fn register(value: u32, step: u32, reads_until_stop: u32) -> FakeRegister {
        FakeRegister { value: Cell::new(value), step, reads: Cell::new(0), reads_until_stop }
    }

    #[test]
    fn waits_go_on_when_the_timer_wraps() {
        let narrow = register(0xabff_fff0, 7, u32::MAX);
        let timer = PmTimer::new(&narrow, false);
        let start = timer.read();
        assert_eq!(start, 0xff_fff0);
        assert_eq!(timer.wait(start, 100), Ok(105));

        let wide = register(u32::MAX - 3, 5, u32::MAX);
        let timer = PmTimer::new(&wide, true);
        let start = timer.read();
        assert_eq!(timer.wait(start, 10), Ok(10));
        assert_eq!(timer.elapsed(u32::MAX, 4), 5);
    }

    #[test]
    fn a_wait_can_last_longer_than_a_round() {
        let register = register(0, 0x40_0000, u32::MAX);
        let timer = PmTimer::new(&register, false);
        assert_eq!(timer.wait(timer.read(), 1 << 26), Ok(1 << 26));
    }

    #[test]
    fn a_missing_or_stopped_timer_ends_the_wait() {
        let missing = register(u32::MAX, 0, 0);
        let timer = PmTimer::new(&missing, true);
        assert_eq!(timer.wait(timer.read(), 1), Err(Stuck));
        assert_eq!(missing.reads.get(), STUCK_READS + 1);

        let stopping = register(0, 1, 50);
        let timer = PmTimer::new(&stopping, false);
        assert_eq!(timer.wait(timer.read(), 100), Err(Stuck));
    }
}
