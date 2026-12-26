//! The controller's thread: events, waiting, and what happens when the controller fails.

use super::device::Device;
use super::ports::Port;
use super::registers::{self, Layout, PortStatus};
use super::start::Memory;
use super::trb::{CompletionCode, Event, Trb};
use crate::drivers::dma::before_handing_over;
use crate::drivers::input;
use crate::drivers::pci::{InterruptKind, PciDevice};
use crate::drivers::registers::{MappedRegisters, Registers};
use crate::drivers::wait::wait_for;
use crate::interrupts::InterruptLine;
use crate::log::{self, Level};
use crate::{time, warning};
use alloc::vec::Vec;
use core::fmt;
use core::time::Duration;

const START_TIME: Duration = Duration::from_millis(100);
/// How often a condition is checked that can come true without an interrupt.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How often the thread looks whether the controller is still there if nothing happens.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// After so many events the controller learns how far the kernel has read. The ring has more.
const MOST_EVENTS_IN_A_ROW: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbError {
    /// The controller has failed for good.
    Controller(&'static str),
    /// The device didn't do what the text says.
    Device(&'static str),
    /// The controller or the device refused what the text names.
    Refused(&'static str, CompletionCode),
    Unplugged,
}

impl fmt::Display for UsbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Controller(what) | Self::Device(what) => formatter.write_str(what),
            Self::Refused(what, code) => write!(formatter, "{what} failed with code {}", code.0),
            Self::Unplugged => formatter.write_str("the device was unplugged"),
        }
    }
}

/// The one command that is under way.
pub struct PendingCommand {
    pub block: u64,
    pub result: Option<(CompletionCode, u8)>,
}

/// The one control transfer that is under way.
pub struct PendingTransfer {
    pub slot: u8,
    /// Setup, data and status.
    pub blocks: [Option<u64>; 3],
    /// Bytes of the data stage that didn't come.
    pub missing: u32,
    pub result: Option<CompletionCode>,
}

pub struct Controller {
    pub pci: PciDevice,
    pub registers: MappedRegisters,
    pub layout: Layout,
    line: &'static InterruptLine,
    idle_time: Duration,
    pub memory: Memory,
    /// By slot number.
    pub devices: Vec<Option<Device>>,
    /// By port number less one.
    pub ports: Vec<Port>,
    pub command: Option<PendingCommand>,
    pub transfer: Option<PendingTransfer>,
}

impl Controller {
    pub fn new(
        pci: PciDevice,
        registers: MappedRegisters,
        layout: Layout,
        line: &'static InterruptLine,
        interrupts: InterruptKind,
        memory: Memory,
    ) -> Self {
        let ports = layout.port_protocols(&registers).into_iter().map(Port::new).collect();
        let devices = (0..=layout.slot_count).map(|_| None).collect();
        let idle_time =
            if interrupts == InterruptKind::None { POLL_INTERVAL } else { CHECK_INTERVAL };
        let (command, transfer) = (None, None);
        Self { pci, registers, layout, line, idle_time, memory, devices, ports, command, transfer }
    }

    /// Returns when the controller has failed.
    pub fn run(mut self) {
        let address = self.pci.info().address;
        let Err(error) = self.start().and_then(|()| self.serve());
        warning!("USB controller at {address}: {error}");
        // Releases all keys and buttons. The memory is never used again, because the controller may still
        // write to it.
        self.devices.clear();
        self.registers.write_u32(self.layout.operational(registers::COMMAND), 0);
        self.pci.disable_interrupts();
        self.pci.stop_dma();
    }

    fn start(&mut self) -> Result<(), UsbError> {
        // SAFETY: the controller has been reset, and knows only its new buffers.
        unsafe { self.pci.enable_dma() };
        before_handing_over();
        let command = registers::COMMAND_RUN | registers::COMMAND_INTERRUPTS;
        self.registers.write_u32(self.layout.operational(registers::COMMAND), command);
        if !wait_for(START_TIME, || self.status() & registers::STATUS_HALTED == 0) {
            return Err(UsbError::Controller("it doesn't start"));
        }
        input::watch_lights(self.line);
        self.power_ports()
    }

    fn serve(&mut self) -> Result<core::convert::Infallible, UsbError> {
        loop {
            self.process_events();
            self.check_health()?;
            if !self.has_work() {
                let events = &self.memory.events;
                self.line.wait_until(self.time_to_wait(), || {
                    events.has_event() || self.slot_without_lights().is_some()
                });
                continue;
            }
            for port in 1..=self.layout.port_count {
                if self.port(port).needs_service(time::now()) {
                    self.serve_port(port)?;
                }
            }
            for slot in 1..=self.layout.slot_count {
                if let Some(endpoint) = self.halted_endpoint(slot) {
                    self.recover_pipe(slot, endpoint)?;
                }
            }
            if let Some(slot) = self.slot_without_lights() {
                self.show_lights(slot)?;
            }
        }
    }

    /// Until the next look at the controller, or until a port has rested.
    fn time_to_wait(&self) -> Duration {
        let now = time::now();
        self.ports.iter().filter_map(|port| port.rest(now)).fold(self.idle_time, Duration::min)
    }

    fn has_work(&self) -> bool {
        let now = time::now();
        self.ports.iter().any(|port| port.needs_service(now))
            || (1..=self.layout.slot_count).any(|slot| self.halted_endpoint(slot).is_some())
            || self.slot_without_lights().is_some()
    }

    fn halted_endpoint(&self, slot: u8) -> Option<u8> {
        self.devices[usize::from(slot)].as_ref()?.halted_endpoint()
    }

    /// A keyboard whose lights don't show what they should.
    fn slot_without_lights(&self) -> Option<u8> {
        let wanted = input::lights();
        let needs_lights =
            |device: &Option<Device>| device.as_ref().is_some_and(|it| it.needs_lights(wanted));
        self.devices.iter().position(needs_lights).map(|slot| slot as u8)
    }

    fn status(&self) -> u32 {
        self.registers.read_u32(self.layout.operational(registers::STATUS))
    }

    pub fn port_status(&self, port: u8) -> PortStatus {
        PortStatus(self.registers.read_u32(self.layout.port(port)))
    }

    /// Handles events until `is_done` returns true or `timeout` has passed. Returns its last result.
    pub fn process_until(
        &mut self,
        timeout: Duration,
        mut is_done: impl FnMut(&mut Self) -> bool,
    ) -> Result<bool, UsbError> {
        let start = time::now();
        loop {
            // Taken before the check, so that it is made once more after the time is up.
            let elapsed = time::now().duration_since(start);
            self.process_events();
            self.check_health()?;
            if is_done(self) {
                return Ok(true);
            }
            if elapsed >= timeout {
                return Ok(false);
            }
            let events = &self.memory.events;
            self.line.wait_until(POLL_INTERVAL.min(timeout - elapsed), || events.has_event());
        }
    }

    /// Lets time pass for a device.
    pub fn pause(&mut self, duration: Duration) -> Result<(), UsbError> {
        self.process_until(duration, |_| false).map(drop)
    }

    fn check_health(&self) -> Result<(), UsbError> {
        let status = self.status();
        let problem = if status == u32::MAX {
            "it is gone"
        } else if status & registers::STATUS_MEMORY_ERROR != 0 {
            "it can't access memory"
        } else if status & registers::STATUS_INTERNAL_ERROR != 0 {
            "it reports an internal error"
        } else if status & registers::STATUS_HALTED != 0 {
            "it has stopped"
        } else {
            return Ok(());
        };
        Err(UsbError::Controller(problem))
    }

    fn process_events(&mut self) {
        if !self.memory.events.has_event() {
            return;
        }
        // An event that comes after this raises an interrupt again.
        let status = self.layout.operational(registers::STATUS);
        self.registers.write_u32(status, registers::STATUS_INTERRUPT);
        let management = self.layout.interrupter(registers::INTERRUPTER_MANAGEMENT);
        let acknowledged = registers::INTERRUPTER_ENABLED | registers::INTERRUPTER_PENDING;
        self.registers.write_u32(management, acknowledged);
        for _ in 0..MOST_EVENTS_IN_A_ROW {
            let Some(trb) = self.memory.events.pop() else { break };
            self.handle(Event::parse(trb));
        }
        let position = self.memory.events.position() | registers::EVENT_HANDLER_BUSY;
        self.registers.write_u64(self.layout.interrupter(registers::EVENT_DEQUEUE), position);
    }

    /// What fits nothing that is under way is dropped.
    fn handle(&mut self, event: Event) {
        match event {
            // Names the place of the next command, which it says nothing about.
            Event::Command { code: CompletionCode::COMMAND_RING_STOPPED, .. } => {}
            Event::Command { block, code, slot } => {
                if let Some(command) = self.command.as_mut().filter(|it| it.block == block) {
                    command.result = Some((code, slot));
                }
            }
            Event::PortChange { port } => {
                if let Some(port) = self.ports.get_mut(usize::from(port).wrapping_sub(1)) {
                    port.note_event(time::now());
                }
            }
            Event::Transfer { slot, endpoint, block, code, missing } => {
                self.handle_transfer(slot, endpoint, block, code, missing);
            }
            Event::Controller(code) => log::write_to_serial(
                Level::Info,
                format_args!("USB controller at {}: event {}", self.pci.info().address, code.0),
            ),
            Event::Unknown => {}
        }
    }

    fn handle_transfer(
        &mut self,
        slot: u8,
        endpoint: u8,
        block: u64,
        code: CompletionCode,
        missing: u32,
    ) {
        if endpoint == super::contexts::CONTROL_ENDPOINT {
            if let Some(transfer) = self.transfer.as_mut().filter(|it| it.slot == slot) {
                transfer.handle(block, code, missing);
            }
            return;
        }
        let device = self.devices.get_mut(usize::from(slot)).and_then(Option::as_mut);
        if let Some(pipe) = device.and_then(|device| device.pipe(endpoint))
            && pipe.handle(block, code, missing)
        {
            self.ring_doorbell(slot, endpoint);
        }
    }

    /// Tells the controller that there are new blocks for an endpoint, or commands in slot 0.
    pub fn ring_doorbell(&self, slot: u8, endpoint: u8) {
        before_handing_over();
        self.registers.write_u32(self.layout.doorbell(slot), endpoint.into());
    }

    pub fn push_command(&mut self, trb: Trb) -> u64 {
        let block = self.memory.commands.push(trb);
        self.ring_doorbell(0, 0);
        block
    }
}

impl PendingTransfer {
    fn handle(&mut self, block: u64, code: CompletionCode, missing: u32) {
        let [setup, data, status] = self.blocks;
        if Some(block) == status || !code.has_moved_data() && [setup, data].contains(&Some(block)) {
            self.result = Some(code);
        } else if Some(block) == data {
            self.missing = missing;
        }
    }
}
