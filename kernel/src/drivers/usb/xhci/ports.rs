//! Watches the ports: devices that come and go.

use super::back_off::BackOff;
use super::controller::{Controller, UsbError};
use super::registers::{PortProtocol, PortStatus, Speed};
use crate::drivers::registers::Registers;
use crate::time::{self, Instant};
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

pub struct Port {
    protocol: Option<PortProtocol>,
    /// Something has happened since the thread last looked.
    pub has_changed: bool,
    /// When the first of the events came that the thread hasn't looked at. It can be busy with
    /// another port for longer than the back-off counts.
    first_event_at: Option<Instant>,
    slot: Option<u8>,
    /// Nothing more is tried until the device is unplugged.
    is_given_up: bool,
    has_reset_dead_link: bool,
    back_off: BackOff,
}

impl Port {
    /// Counts as changed, so that the thread looks at all ports when it starts.
    pub fn new(protocol: Option<PortProtocol>) -> Self {
        Self {
            protocol,
            has_changed: true,
            first_event_at: None,
            slot: None,
            is_given_up: false,
            has_reset_dead_link: false,
            back_off: BackOff::default(),
        }
    }

    pub fn note_event(&mut self, now: Instant) {
        self.has_changed = true;
        self.first_event_at.get_or_insert(now);
    }

    /// How long the port must be left alone before it needs service.
    pub fn rest(&self, now: Instant) -> Option<Duration> {
        self.has_changed.then(|| self.back_off.remaining_rest(now))
    }

    pub fn needs_service(&self, now: Instant) -> bool {
        self.has_changed && self.back_off.remaining_rest(now).is_zero()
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
        let changed_at = self.port(port).first_event_at.take().unwrap_or_else(time::now);
        let Some(protocol) = self.port(port).protocol else { return Ok(()) };
        let status = self.port_status(port);
        self.write_port(port, status.acknowledgement());
        let is_new = status.has_connection_changed();
        if let Some(slot) = self.port(port).slot {
            if status.is_connected() && status.is_enabled() && !is_new {
                return Ok(());
            }
            self.port(port).slot = None;
            self.port(port).back_off.note_change(changed_at);
            self.remove_device(slot)?;
            self.note_loss(port);
            return Ok(());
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
            self.port(port).back_off.note_empty(time::now());
            return self.revive_link(port, protocol, status);
        }
        self.port(port).has_reset_dead_link = false;
        if self.port(port).is_given_up {
            return Ok(());
        }
        self.port(port).back_off.note_change(changed_at);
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
        if !self.is_stable(port)? {
            self.note_loss(port);
            return Ok(());
        }
        let mut last_error = None;
        for attempt in 0..ATTACH_TRIES {
            let speed = self.reset_port(port, protocol, attempt > 0);
            match speed.and_then(|speed| self.add_device(port, speed, protocol.slot_type)) {
                Ok(slot) => {
                    self.port(port).slot = Some(slot);
                    self.port(port).back_off.note_attached(time::now());
                    return Ok(());
                }
                Err(error @ UsbError::Controller(_)) => return Err(error),
                Err(UsbError::Unplugged) => {
                    self.note_loss(port);
                    return Ok(());
                }
                Err(error) => last_error = Some(error),
            }
        }
        let status = self.port_status(port);
        if !status.is_connected() || status.has_connection_changed() {
            self.note_loss(port);
            return Ok(());
        }
        if let Some(error) = last_error {
            warning!("USB port {port}: {error}");
        }
        self.port(port).is_given_up = true;
        Ok(())
    }

    /// Has the port looked at again, at once or after a rest.
    fn note_loss(&mut self, port: u8) {
        self.port(port).has_changed = true;
        if self.port(port).back_off.note_loss(time::now()) {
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
