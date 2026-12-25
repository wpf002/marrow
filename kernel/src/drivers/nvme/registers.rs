//! The controller's registers, as the NVM Express base specification numbers them.

use core::time::Duration;

pub const CAPABILITIES: u64 = 0x00;
pub const CONFIGURATION: u64 = 0x14;
pub const STATUS: u64 = 0x1c;
pub const ADMIN_QUEUE_ATTRIBUTES: u64 = 0x24;
pub const ADMIN_SUBMISSION_QUEUE: u64 = 0x28;
pub const ADMIN_COMPLETION_QUEUE: u64 = 0x30;
pub const READY_TIMEOUTS: u64 = 0x68;
pub const DOORBELLS: u64 = 0x1000;

pub const CONFIGURATION_ENABLE: u32 = 1 << 0;
const SUBMISSION_ENTRY_SIZE_SHIFT: u32 = 16;
const COMPLETION_ENTRY_SIZE_SHIFT: u32 = 20;
/// Enabled, with the NVM command set, pages of 4 KiB, round robin arbitration, and queue entries of
/// 64 and 16 bytes.
pub const CONFIGURATION_FOR_USE: u32 =
    CONFIGURATION_ENABLE | 6 << SUBMISSION_ENTRY_SIZE_SHIFT | 4 << COMPLETION_ENTRY_SIZE_SHIFT;

pub const STATUS_READY: u32 = 1 << 0;
pub const STATUS_FATAL: u32 = 1 << 1;
/// What a register of a missing device reads as.
pub const GONE: u32 = u32::MAX;

const TIMEOUT_UNIT: Duration = Duration::from_millis(500);
/// A controller can ask for up to nine hours. The boot waits for this long at most.
const MOST_READY_TIME: Duration = Duration::from_secs(60);
const SMALLEST_PAGE_SHIFT: u32 = 12;

/// The capabilities register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities(pub u64);

impl Capabilities {
    fn field(self, shift: u32, width: u32) -> u32 {
        (self.0 >> shift) as u32 & ((1 << width) - 1)
    }

    /// The most entries that an I/O queue can have, at least one.
    pub fn most_queue_entries(self) -> usize {
        self.field(0, 16) as usize + 1
    }

    /// How long the controller may take to become ready or to stop. Newer controllers have a
    /// register of their own for it, `ready_timeouts`, which counts in the same unit.
    pub fn ready_time_limit(self, ready_timeouts: u32) -> Duration {
        let units = self.field(24, 8).max(ready_timeouts & 0xffff);
        (TIMEOUT_UNIT * units.max(1)).min(MOST_READY_TIME)
    }

    /// True if the controller has the register with the longer timeouts.
    pub fn has_ready_timeouts(self) -> bool {
        self.field(59, 2) != 0
    }

    /// The distance between two doorbells in bytes.
    fn doorbell_stride(self) -> u64 {
        4 << self.field(32, 4)
    }

    pub fn submission_doorbell(self, queue: u16) -> u64 {
        DOORBELLS + 2 * u64::from(queue) * self.doorbell_stride()
    }

    pub fn completion_doorbell(self, queue: u16) -> u64 {
        DOORBELLS + (2 * u64::from(queue) + 1) * self.doorbell_stride()
    }

    pub fn has_nvm_command_set(self) -> bool {
        self.field(37, 1) != 0
    }

    pub fn smallest_page_size(self) -> usize {
        1 << (SMALLEST_PAGE_SHIFT + self.field(48, 4))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_are_taken_apart() {
        let capabilities = Capabilities(0x0800_0020_0f01_07ff);
        assert_eq!(capabilities.most_queue_entries(), 2048);
        assert_eq!(capabilities.ready_time_limit(0), Duration::from_millis(7500));
        assert_eq!(capabilities.ready_time_limit(0x0001_0020), Duration::from_secs(16));
        assert!(capabilities.has_nvm_command_set() && capabilities.has_ready_timeouts());
        assert_eq!(capabilities.smallest_page_size(), 4096);
        assert_eq!(capabilities.submission_doorbell(1), 0x1008);
        assert_eq!(capabilities.completion_doorbell(1), 0x100c);
    }

    #[test]
    fn extreme_capabilities_stay_in_range() {
        let none = Capabilities(0);
        assert_eq!(none.most_queue_entries(), 1);
        assert_eq!(none.ready_time_limit(0), TIMEOUT_UNIT);
        assert!(!none.has_nvm_command_set());
        let all = Capabilities(u64::MAX);
        assert_eq!(all.most_queue_entries(), 65536);
        assert_eq!(all.smallest_page_size(), 1 << 27);
        assert_eq!(all.completion_doorbell(1), 0x1000 + 3 * (4 << 15));
    }

    #[test]
    fn no_controller_can_hold_up_the_boot_for_hours() {
        let limit = Capabilities(u64::MAX).ready_time_limit(u32::MAX);
        assert_eq!(limit, Duration::from_secs(60));
    }
}
