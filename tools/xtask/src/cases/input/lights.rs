//! The lights of keyboards, as QEMU sees what the guest sends to them.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use super::{LAST_KEY, READY, wait_for_keyboard_line};
use crate::guest::Guest;
use crate::qemu::option_value;
use crate::rig::Rig;

const TOGGLES: [&str; 4] = ["caps_lock", "num_lock", "caps_lock", "num_lock"];
/// Num Lock is on at the start. The orders of the bits differ.
const PS2_LIGHTS: [u8; 5] = [2, 6, 4, 0, 2];
const USB_LIGHTS: [u8; 5] = [1, 3, 2, 0, 1];
/// Until a light has followed its key.
const PAUSE: Duration = Duration::from_millis(400);

const PS2_TRACE: &str = "ps2_set_ledstate";
const QEMU_LOG: &str = "qemu.log";
/// Everything that goes to and from the USB keyboard.
const PACKETS: &str = "keyboard.pcap";
/// The request that sets the lights: SET_REPORT for the output report of interface 0, one byte.
const SET_REPORT: [u8; 8] = [0x21, 0x09, 0x00, 0x02, 0x00, 0x00, 0x01, 0x00];
/// From the request in the header of a packet to the end of the header, where the data begins.
const REQUEST_TO_DATA: usize = 24;

pub struct Lights {
    directory: PathBuf,
    is_usb: bool,
}

impl Lights {
    pub fn build(directory: &Path, is_usb: bool) -> Result<Box<dyn Rig>, String> {
        Ok(Box::new(Self { directory: directory.to_owned(), is_usb }))
    }

    fn seen(&self) -> Result<Vec<u8>, String> {
        let path = self.directory.join(if self.is_usb { PACKETS } else { QEMU_LOG });
        let bytes =
            fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Ok(if self.is_usb { usb_lights(&bytes) } else { ps2_lights(&bytes) })
    }
}

impl Rig for Lights {
    fn arguments(&self) -> Result<Vec<String>, String> {
        if !self.is_usb {
            return Ok(vec!["-trace".to_owned(), PS2_TRACE.to_owned()]);
        }
        let packets = option_value(&self.directory.join(PACKETS))?;
        let keyboard = format!("usb-kbd,pcap={packets}");
        Ok(["-device", "qemu-xhci", "-device", &keyboard].map(str::to_owned).to_vec())
    }

    fn exercise(&mut self, guest: &mut Guest) -> Result<(), String> {
        guest.wait_for_line(READY)?;
        if self.is_usb {
            wait_for_keyboard_line(guest)?;
        }
        thread::sleep(PAUSE);
        for key in TOGGLES.into_iter().chain([LAST_KEY]) {
            guest.qmp()?.send_keys(&[(key, true), (key, false)])?;
            thread::sleep(PAUSE);
        }
        Ok(())
    }

    fn verify(&mut self) -> Result<(), String> {
        let expected = if self.is_usb { USB_LIGHTS } else { PS2_LIGHTS };
        let seen = self.seen()?;
        // The keyboard itself turns all of them off when it is reset.
        let start = seen.iter().position(|&lights| lights != 0).unwrap_or(seen.len());
        let mut changes = seen[start..].to_vec();
        changes.dedup();
        if changes == expected {
            Ok(())
        } else {
            Err(format!("the lights were {changes:?}, not {expected:?}"))
        }
    }
}

fn ps2_lights(log: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(log)
        .lines()
        .filter(|line| line.starts_with(PS2_TRACE))
        .filter_map(|line| line.rsplit(' ').next()?.parse().ok())
        .collect()
}

fn usb_lights(packets: &[u8]) -> Vec<u8> {
    packets
        .windows(REQUEST_TO_DATA + 1)
        .filter(|window| window.starts_with(&SET_REPORT))
        .map(|window| window[REQUEST_TO_DATA])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lights_are_read_from_both_kinds_of_records() {
        let log =
            b"ps2_set_ledstate 0x104 ledstate 0\nother 3\nps2_set_ledstate 0x104 ledstate 6\n";
        assert_eq!(ps2_lights(log), [0, 6]);
        let mut packets = vec![0; 40];
        packets.extend(SET_REPORT);
        packets.extend([0; 16]);
        packets.extend([3, 0, 0]);
        assert_eq!(usb_lights(&packets), [3]);
        assert_eq!(usb_lights(&packets[..64]), []);
    }
}
