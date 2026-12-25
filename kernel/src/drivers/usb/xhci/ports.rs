//! Watches the ports: devices that come and go.

use super::controller::{Controller, UsbError};
use super::registers::{PortProtocol, PortStatus, Speed};
use crate::drivers::registers::Registers;
use crate::warning;
use core::time::Duration;

/// How long a connection must stay before it counts.
const DEBOUNCE_TIME: Duration = Duration::from_millis(100);
const DEBOUNCE_TRIES: usize = 10;
const POWER_TIME: Duration = Duration::from_millis(20);
const RESET_TIME: Duration = Duration::from_millis(500);
/// A device may rest so long after a reset.
const RESET_RECOVERY_TIME: Duration = Duration::from_millis(20);
const LINK_TRAINING_TIME: Duration = Duration::from_millis(500);
const ATTACH_TRIES: usize = 3;
/// After so many devices in a row that were gone at once, the port waits for its next change.
const MOST_LOST_DEVICES: usize = 5;

pub struct Port {
    protocol: Option<PortProtocol>,
    /// Something has happened since the thread last looked.
    pub has_changed: bool,
    slot: Option<u8>,
    /// Nothing more is tried until the device is unplugged.
    is_given_up: bool,
    has_reset_dead_link: bool,
    lost_devices: usize,
}

impl Port {
    /// Counts as changed, so that the thread looks at all ports when it starts.
    pub fn new(protocol: Option<PortProtocol>) -> Self {
        Self {
            protocol,
            has_changed: true,
            slot: None,
            is_given_up: false,
            has_reset_dead_link: false,
            lost_devices: 0,
        }
    }
}

impl Controller {
    /// Ports are counted from 1.
    pub fn port(&mut self, port: u8) -> &mut Port {
        &mut self.ports[usize::from(port) - 1]
    }

    /// For a device that was removed although it is still plugged in.
    pub fn give_up_port(&mut self, port: u8) {
        self.port(port).slot = None;
        self.port(port).is_given_up = true;
    }

    fn write_port(&self, port: u8, value: u32) {
        self.registers.write_u32(self.layout.port(port), value);
    }

    pub fn power_ports(&mut self) -> Result<(), UsbError> {
        if !self.layout.has_port_power {
            return Ok(());
        }
        for port in 1..=self.layout.port_count {
            let status = self.port_status(port);
            if !status.is_powered() {
                self.write_port(port, status.with_power());
            }
        }
        self.pause(POWER_TIME)
    }

    /// Brings what the kernel knows about a port up to date.
    pub fn serve_port(&mut self, port: u8) -> Result<(), UsbError> {
        self.port(port).has_changed = false;
        let Some(protocol) = self.port(port).protocol else { return Ok(()) };
        let status = self.port_status(port);
        self.write_port(port, status.acknowledgement());
        let is_new = status.has_connection_changed();
        if let Some(slot) = self.port(port).slot {
            if status.is_connected() && status.is_enabled() && !is_new {
                return Ok(());
            }
            self.port(port).slot = None;
            self.remove_device(slot)?;
        }
        if is_new || !status.is_connected() {
            self.port(port).is_given_up = false;
        }
        if status.has_over_current() {
            if !self.port(port).is_given_up {
                warning!("USB port {port}: the device takes too much current");
            }
            self.port(port).is_given_up = true;
            return Ok(());
        }
        if !status.is_connected() {
            return self.revive_link(port, protocol, status);
        }
        self.port(port).has_reset_dead_link = false;
        if self.port(port).is_given_up {
            return Ok(());
        }
        self.attach(port, protocol)
    }

    /// A USB 3 link that failed shows no device until it gets a warm reset.
    fn revive_link(
        &mut self,
        port: u8,
        protocol: PortProtocol,
        status: PortStatus,
    ) -> Result<(), UsbError> {
        if protocol.is_usb_3 && status.has_link_failed() && !self.port(port).has_reset_dead_link {
            self.port(port).has_reset_dead_link = true;
            self.write_port(port, status.with_warm_reset());
            self.process_until(RESET_TIME, |it| it.port_status(port).has_reset_ended())?;
            self.port(port).has_changed = true;
        }
        Ok(())
    }

    fn attach(&mut self, port: u8, protocol: PortProtocol) -> Result<(), UsbError> {
        let mut last_error = UsbError::Device("the connection isn't stable");
        if self.is_stable(port)? {
            for attempt in 0..ATTACH_TRIES {
                let speed = self.reset_port(port, protocol, attempt > 0);
                match speed.and_then(|speed| self.add_device(port, speed, protocol.slot_type)) {
                    Ok(slot) => {
                        self.port(port).slot = Some(slot);
                        self.port(port).lost_devices = 0;
                        return Ok(());
                    }
                    Err(error @ UsbError::Controller(_)) => return Err(error),
                    Err(UsbError::Unplugged) => {
                        self.note_lost_device(port);
                        return Ok(());
                    }
                    Err(error) => last_error = error,
                }
            }
        }
        if self.port_status(port).is_connected() {
            warning!("USB port {port}: {last_error}");
        }
        self.port(port).is_given_up = true;
        Ok(())
    }

    /// Looks at the port again, unless its connection never lasts.
    fn note_lost_device(&mut self, port: u8) {
        let state = self.port(port);
        state.lost_devices += 1;
        state.has_changed |= state.lost_devices < MOST_LOST_DEVICES;
        if state.lost_devices == MOST_LOST_DEVICES {
            state.lost_devices = 0;
            state.is_given_up = true;
            warning!("USB port {port}: the connection doesn't last");
        }
    }

    /// Waits until the plug has settled. Returns false if it doesn't, or is out again.
    fn is_stable(&mut self, port: u8) -> Result<bool, UsbError> {
        for _ in 0..DEBOUNCE_TRIES {
            let has_changed = self.process_until(DEBOUNCE_TIME, |it| {
                let status = it.port_status(port);
                status.has_connection_changed() || !status.is_connected()
            })?;
            if !has_changed {
                return Ok(true);
            }
            self.write_port(port, self.port_status(port).acknowledgement());
            self.pause(RESET_RECOVERY_TIME)?;
        }
        Ok(false)
    }

    /// Makes the port usable and returns the speed of the device. A USB 3 link is already up unless
    /// something went wrong.
    fn reset_port(
        &mut self,
        port: u8,
        protocol: PortProtocol,
        is_forced: bool,
    ) -> Result<Speed, UsbError> {
        let is_up = |status: PortStatus| status.is_enabled() && status.is_link_active();
        let needs_reset = !protocol.is_usb_3
            || is_forced
            || !self.process_until(LINK_TRAINING_TIME, |it| {
                let status = it.port_status(port);
                is_up(status) || status.has_link_failed()
            })?
            || !is_up(self.port_status(port));
        if needs_reset {
            let status = self.port_status(port);
            let is_warm = protocol.is_usb_3 && !status.is_enabled();
            self.write_port(
                port,
                if is_warm { status.with_warm_reset() } else { status.with_reset() },
            );
            let has_ended =
                self.process_until(RESET_TIME, |it| it.port_status(port).has_reset_ended())?;
            let status = self.port_status(port);
            if status.is_connected() && !status.has_connection_changed() {
                self.write_port(port, status.acknowledgement());
            }
            if !has_ended {
                return Err(UsbError::Device("the port reset doesn't end"));
            }
            self.pause(RESET_RECOVERY_TIME)?;
        }
        let status = self.port_status(port);
        if !status.is_connected() || status.has_connection_changed() {
            return Err(UsbError::Unplugged);
        }
        if !status.is_enabled() {
            return Err(UsbError::Device("the port isn't enabled after a reset"));
        }
        status.speed().ok_or(UsbError::Device("the port has no speed"))
    }
}
