//! What a case adds to its machine: devices, their files on the host, and a peer that acts while the
//! guest runs.

use std::path::Path;

use crate::guest::Guest;

pub trait Rig {
    /// Goes at the end of QEMU's command line, on every boot of the case.
    fn arguments(&self) -> Result<Vec<String>, String>;

    /// Runs beside the guest from its start on. The case goes on once this returns, and fails if
    /// it returns an error.
    fn exercise(&mut self, _guest: &mut Guest) -> Result<(), String> {
        Ok(())
    }

    /// Runs after QEMU has ended, if the guest has done everything right.
    fn verify(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Prepares the files in the directory of the case, which may hold those of an earlier run.
pub type BuildRig = fn(&Path) -> Result<Box<dyn Rig>, String>;

/// Devices that need nothing from the host.
pub struct Devices(pub &'static [&'static str]);

impl Rig for Devices {
    fn arguments(&self) -> Result<Vec<String>, String> {
        Ok(self.0.iter().map(|&argument| argument.to_owned()).collect())
    }
}
