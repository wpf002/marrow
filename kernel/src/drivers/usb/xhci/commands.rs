//! Commands to the controller and requests to devices.

use super::contexts::CONTROL_ENDPOINT;
use super::controller::{Controller, PendingCommand, PendingTransfer, UsbError};
use super::device::Device;
use super::registers;
use super::trb::{CompletionCode, Setup, Trb};
use crate::drivers::dma::after_taking_back;
use core::time::Duration;

/// Longer than a device may take to answer, which some commands wait for.
const COMMAND_TIME: Duration = Duration::from_secs(5);
const ABORT_TIME: Duration = Duration::from_secs(5);
const REQUEST_TIME: Duration = Duration::from_secs(2);

impl Controller {
    /// Returns the slot that the controller names in its answer.
    pub fn execute(&mut self, what: &'static str, trb: Trb) -> Result<u8, UsbError> {
        let block = self.push_command(trb);
        self.command = Some(PendingCommand { block, result: None });
        let has_result = |it: &mut Self| it.command.as_ref().is_some_and(|it| it.result.is_some());
        if !self.process_until(COMMAND_TIME, has_result)? {
            self.abort_command()?;
        }
        match self.command.take().and_then(|command| command.result) {
            Some((CompletionCode::SUCCESS, slot)) => Ok(slot),
            Some((code, _)) => Err(UsbError::Refused(what, code)),
            // Not every controller reports the end of a command that it was made to give up.
            None => Err(UsbError::Refused(what, CompletionCode::COMMAND_ABORTED)),
        }
    }

    /// Makes the controller give up the command and stop the ring, which the next doorbell starts
    /// again. The command can still have succeeded.
    fn abort_command(&mut self) -> Result<(), UsbError> {
        registers::abort_command(&self.registers, &self.layout, self.memory.commands.position());
        let has_stopped = self.process_until(ABORT_TIME, |it| {
            !registers::is_command_ring_running(&it.registers, &it.layout)
        })?;
        if !has_stopped {
            return Err(UsbError::Controller("it doesn't give up a command"));
        }
        // What the controller reported before the ring stopped is in the event ring by now.
        self.process_until(Duration::ZERO, |_| true).map(drop)
    }

    /// Panics if there is no device, which only the code that removes devices can cause.
    pub fn device(&mut self, slot: u8) -> &mut Device {
        self.devices[usize::from(slot)].as_mut().expect("the slot has a device")
    }

    /// Sends a request without data.
    pub fn request(&mut self, what: &'static str, slot: u8, setup: Setup) -> Result<(), UsbError> {
        self.transfer(what, slot, setup, 0).map(drop)
    }

    /// Sends a request and copies the answer to `answer`. Returns how many bytes came.
    pub fn read(
        &mut self,
        what: &'static str,
        slot: u8,
        setup: Setup,
        answer: &mut [u8],
    ) -> Result<usize, UsbError> {
        let length = answer.len().min(self.device(slot).data.byte_length()) as u16;
        let received = self.transfer(what, slot, setup, length)?;
        self.device(slot).data.copy_to(0, &mut answer[..received]);
        Ok(received)
    }

    /// Sends a request with a few bytes of data.
    pub fn write(
        &mut self,
        what: &'static str,
        slot: u8,
        setup: Setup,
        data: &[u8],
    ) -> Result<(), UsbError> {
        self.device(slot).data.copy_from(0, data);
        self.transfer(what, slot, setup, data.len() as u16).map(drop)
    }

    fn transfer(
        &mut self,
        what: &'static str,
        slot: u8,
        setup: Setup,
        length: u16,
    ) -> Result<usize, UsbError> {
        let device = self.device(slot);
        let port = device.place.port;
        let buffer = device.data.physical_address(0);
        let blocks = Trb::control_transfer(setup, buffer, length)
            .map(|trb| trb.map(|trb| device.control_ring.push(trb)));
        self.transfer = Some(PendingTransfer { slot, blocks, missing: 0, result: None });
        self.ring_doorbell(slot, CONTROL_ENDPOINT);
        let mut is_unplugged = false;
        let has_ended = self.process_until(REQUEST_TIME, |it| {
            let status = it.port_status(port);
            is_unplugged = !status.is_connected() || status.has_connection_changed();
            is_unplugged || it.transfer.as_ref().is_some_and(|it| it.result.is_some())
        })?;
        let transfer = self.transfer.take();
        if is_unplugged {
            return Err(UsbError::Unplugged);
        }
        if !has_ended {
            self.cancel_transfer(slot)?;
            return Err(UsbError::Device("the device doesn't answer"));
        }
        after_taking_back();
        match transfer.and_then(|it| it.result.map(|code| (code, it.missing))) {
            Some((code, missing)) if code.has_moved_data() => {
                Ok(usize::from(length).saturating_sub(missing as usize))
            }
            Some((code, _)) => {
                self.restart_endpoint(slot, CONTROL_ENDPOINT)?;
                Err(UsbError::Refused(what, code))
            }
            None => Err(UsbError::Controller("it lost a transfer")),
        }
    }

    /// Lets an endpoint go on after an error, behind everything in its ring.
    pub fn restart_endpoint(&mut self, slot: u8, endpoint: u8) -> Result<(), UsbError> {
        self.execute("resetting an endpoint", Trb::reset_endpoint(slot, endpoint))?;
        self.skip_ring(slot, endpoint)
    }

    /// Takes back a request that got no answer, so that the next one doesn't wait behind it.
    fn cancel_transfer(&mut self, slot: u8) -> Result<(), UsbError> {
        let stop = Trb::stop_endpoint(slot, CONTROL_ENDPOINT);
        match self.execute("stopping an endpoint", stop) {
            Ok(_) => self.skip_ring(slot, CONTROL_ENDPOINT),
            // The device has refused the request after all, which halts the endpoint.
            Err(UsbError::Refused(..)) => self.restart_endpoint(slot, CONTROL_ENDPOINT),
            Err(error) => Err(error),
        }
    }

    /// Makes a stopped endpoint go on behind everything in its ring.
    fn skip_ring(&mut self, slot: u8, endpoint: u8) -> Result<(), UsbError> {
        let device = self.device(slot);
        let position = match device.pipe(endpoint) {
            Some(pipe) => pipe.ring.position(),
            None => device.control_ring.position(),
        };
        let command = Trb::set_dequeue_pointer(slot, endpoint, position);
        self.execute("moving an endpoint", command).map(drop)
    }
}
