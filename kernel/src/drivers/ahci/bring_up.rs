//! Taking the adapter over from the firmware, and starting and recovering its ports.

use super::identify::{DriveIdentity, IdentityError};
use super::port::{IDENTITY_OFFSET, Port, STATUS_SHORT_TRANSFER};
use super::registers::*;
use crate::drivers::disk::queue::DiskHardware;
use crate::drivers::disk::requests::{Event, Recovery, RequestTarget};
use crate::drivers::error::DriverError;
use crate::drivers::registers::{MappedRegisters, Registers};
use crate::drivers::wait::{delay, wait_for};
use crate::time;
use core::time::Duration;

/// The firmware gives the adapter up within the first time, or says that it is busy and then has
/// the second one.
const HANDOFF_TIME_LIMIT: Duration = Duration::from_millis(25);
const BUSY_HANDOFF_TIME_LIMIT: Duration = Duration::from_secs(2);
const RESET_TIME_LIMIT: Duration = Duration::from_secs(1);
const STOP_TIME_LIMIT: Duration = Duration::from_millis(500);
/// How long a drive takes at most until its presence shows, with a margin.
pub const DETECTION_TIME_LIMIT: Duration = Duration::from_millis(100);
/// How long the link to a drive that is there may take.
const LINK_TIME_LIMIT: Duration = Duration::from_secs(1);
/// A reset signal must last at least 1 ms.
const LINK_RESET_TIME: Duration = Duration::from_millis(2);
/// A hard disk that stands still has to spin up first.
pub const DRIVE_TIME_LIMIT: Duration = Duration::from_secs(20);
pub const IDENTIFY_TIME_LIMIT: Duration = Duration::from_secs(20);
/// How long a drive gets in any case, even if the time for it has passed.
pub const LEAST_IDENTIFY_TIME: Duration = Duration::from_secs(2);
/// A drive that starts up, or a loose plug, can connect again while it is identified.
const MOST_CONNECTIONS: usize = 3;

/// Resets the adapter, which is in the state in which the firmware left it. Afterwards no port runs.
pub fn reset_adapter(registers: &MappedRegisters) -> Result<(), DriverError> {
    if registers.read_u32(GLOBAL_CONTROL) == GONE {
        return Err(DriverError::Failed("the registers don't answer"));
    }
    take_from_firmware(registers);
    // Until this bit is set, no other register may be written.
    registers.write_u32(GLOBAL_CONTROL, registers.read_u32(GLOBAL_CONTROL) | CONTROL_AHCI);
    registers.write_u32(GLOBAL_CONTROL, CONTROL_AHCI | CONTROL_RESET);
    if !wait_for(RESET_TIME_LIMIT, || registers.read_u32(GLOBAL_CONTROL) & CONTROL_RESET == 0) {
        return Err(DriverError::TimedOut("the reset of the adapter"));
    }
    // The reset can put the adapter back into its old mode.
    registers.write_u32(GLOBAL_CONTROL, CONTROL_AHCI);
    if registers.read_u32(GLOBAL_CONTROL) & CONTROL_AHCI == 0 {
        return Err(DriverError::Failed("switching the adapter to AHCI"));
    }
    Ok(())
}

fn take_from_firmware(registers: &MappedRegisters) {
    let extended = registers.read_u32(EXTENDED_CAPABILITIES);
    if extended & EXTENDED_CAPABILITY_HANDOFF == 0 {
        return;
    }
    registers.write_u32(HANDOFF, registers.read_u32(HANDOFF) | HANDOFF_KERNEL_OWNS);
    let has_let_go = || registers.read_u32(HANDOFF) & HANDOFF_FIRMWARE_OWNS == 0;
    if !wait_for(HANDOFF_TIME_LIMIT, has_let_go)
        && registers.read_u32(HANDOFF) & HANDOFF_FIRMWARE_BUSY != 0
    {
        wait_for(BUSY_HANDOFF_TIME_LIMIT, has_let_go);
    }
    // Firmware that never lets go has given up its right to the adapter, so the result makes no
    // difference.
}

impl Port<MappedRegisters> {
    /// Stops the port, gives it its memory and lets it talk to a drive, without waiting for one.
    pub fn prepare(&mut self) -> Result<(), DriverError> {
        self.stop()?;
        self.set_addresses();
        self.clear_events();
        self.write(LINK_CONTROL, LINK_CONTROL_STAY_AWAKE);
        let command =
            self.read(COMMAND) & !(COMMAND_LINK_MASK | COMMAND_AGGRESSIVE_POWER | COMMAND_START);
        let command = command | COMMAND_RECEIVE | COMMAND_POWER_ON | COMMAND_SPIN_UP;
        self.write(COMMAND, command | COMMAND_LINK_ACTIVE);
        Ok(())
    }

    /// Afterwards the port doesn't access memory.
    pub fn stop(&self) -> Result<(), DriverError> {
        self.write(INTERRUPT_ENABLE, 0);
        self.stop_commands()?;
        self.write(COMMAND, self.read(COMMAND) & !COMMAND_RECEIVE);
        self.wait_until_clear(COMMAND_RECEIVE_RUNNING)
    }

    fn stop_commands(&self) -> Result<(), DriverError> {
        self.write(COMMAND, self.read(COMMAND) & !COMMAND_START);
        self.wait_until_clear(COMMAND_LIST_RUNNING)
    }

    fn wait_until_clear(&self, running: u32) -> Result<(), DriverError> {
        let is_clear = wait_for(STOP_TIME_LIMIT, || self.read(COMMAND) & running == 0);
        is_clear.then_some(()).ok_or(DriverError::TimedOut("a port doesn't stop"))
    }

    /// Resets the link and the drive. The port must not run commands.
    pub fn reset_link(&self) {
        self.write(LINK_CONTROL, LINK_CONTROL_STAY_AWAKE | LINK_CONTROL_RESET);
        delay(LINK_RESET_TIME);
        self.write(LINK_CONTROL, LINK_CONTROL_STAY_AWAKE);
    }

    /// Waits for the drive on a link that isn't empty, and returns what it is.
    pub fn wait_for_drive(&mut self, time_limit: Duration) -> Result<DriveKind, DriverError> {
        if !wait_for(LINK_TIME_LIMIT, || self.link() == Link::Active) {
            return Err(DriverError::TimedOut("the link to a drive"));
        }
        // The task file follows the drive only once the news of its connection is cleared. A drive
        // that starts up may connect more than once.
        let is_ready = wait_for(time_limit, || {
            self.clear_events();
            !self.is_drive_busy()
        });
        if !is_ready {
            return Err(DriverError::TimedOut("a drive doesn't become ready"));
        }
        Ok(DriveKind::from_signature(self.read(SIGNATURE)))
    }

    /// Lets the port run commands. The drive must be ready.
    pub fn start_commands(&mut self) {
        self.acknowledge();
        self.write(INTERRUPT_ENABLE, INTERRUPTS_IN_USE);
        self.write(COMMAND, self.read(COMMAND) | COMMAND_START);
    }

    /// Asks the drive who it is. No other command may be under way.
    pub fn identify(&mut self, time_limit: Duration) -> Result<DriveIdentity, DriverError> {
        self.start_identify();
        let mut event = None;
        wait_for(time_limit, || {
            event = self.poll();
            event.is_some()
        });
        match event {
            None => return Err(DriverError::TimedOut("identifying a drive")),
            Some(Event::Finished { result: Ok(()), .. }) => {}
            // Not every adapter counts here. The parser finds out whether the identity is there.
            Some(Event::Finished { result: Err(STATUS_SHORT_TRANSFER), .. }) => {}
            Some(_) => return Err(DriverError::Failed("identifying a drive")),
        }
        DriveIdentity::parse(self.memory(), IDENTITY_OFFSET).map_err(|error| match error {
            IdentityError::Invalid(what) => DriverError::Invalid(what),
            IdentityError::Unsupported(what) => DriverError::Unsupported(what),
        })
    }

    /// Resets a disk and identifies it. If it is connected again meanwhile, this starts over.
    pub fn reset_and_identify(
        &mut self,
        time_limit: Duration,
    ) -> Result<DriveIdentity, DriverError> {
        let start = time::now();
        let remaining = || {
            time_limit.saturating_sub(time::now().duration_since(start)).max(LEAST_IDENTIFY_TIME)
        };
        let mut last_error = DriverError::Failed("the connection to a drive doesn't last");
        for _ in 0..MOST_CONNECTIONS {
            let has_stopped = self.stop_commands().is_ok();
            self.abandon_command();
            self.reset_link();
            // A port that hung on its drive can stop now.
            let stopped = if has_stopped { Ok(()) } else { self.stop_commands() };
            let result = match stopped.and_then(|()| self.wait_for_drive(remaining())) {
                Ok(DriveKind::Ata) => {
                    self.start_commands();
                    self.identify(remaining())
                }
                Ok(_) => Err(DriverError::Failed("the drive is no disk any more")),
                Err(error) => Err(error),
            };
            self.acknowledge();
            if !self.was_link_down() && self.link() == Link::Active {
                return result;
            }
            if let Err(error) = result {
                last_error = error;
            }
        }
        Err(last_error)
    }
}

/// A port whose drive is known.
pub struct DrivePort {
    pub port: Port<MappedRegisters>,
    pub identity: DriveIdentity,
}

impl RequestTarget for DrivePort {
    type Command = super::command::Command;

    fn most_active(&self) -> usize {
        self.port.most_active()
    }

    fn start(&mut self, slot: usize, command: &Self::Command) {
        self.port.start(slot, command);
    }

    fn poll(&mut self) -> Option<Event> {
        self.port.poll()
    }

    fn is_alive(&self) -> bool {
        self.port.is_alive()
    }
}

impl DrivePort {
    /// Starts the port again after an error. The drive is reset and identified if it may be another
    /// one, isn't ready for a command or still has one that it never answered.
    fn restart(&mut self) -> Result<Recovery, DriverError> {
        let has_stopped = self.port.stop_commands().is_ok();
        let has_command = self.port.abandon_command();
        if has_stopped && !has_command && self.port.is_ready_for_command() {
            self.port.start_commands();
            return Ok(Recovery::Resumed);
        }
        // Data for one disk must not go to another.
        if self.port.reset_and_identify(DRIVE_TIME_LIMIT + IDENTIFY_TIME_LIMIT)? != self.identity {
            return Err(DriverError::Failed("there is another drive now"));
        }
        Ok(Recovery::Reset)
    }
}

impl DiskHardware for DrivePort {
    fn recover(&mut self) -> Result<Recovery, DriverError> {
        let result = self.restart();
        if result.is_err() {
            // Whether it stops makes no difference, because the memory of a failed disk is never
            // used again.
            let _ = self.port.stop();
        }
        result
    }
}
