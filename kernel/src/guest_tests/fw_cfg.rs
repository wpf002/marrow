//! Reads a named item from QEMU's firmware configuration device.

use core::fmt;

/// The device's two registers. Selecting an item starts reading it at its first byte.
pub trait Registers {
    fn select(&self, item: u16);
    fn read(&self) -> u8;
}

const SIGNATURE_ITEM: u16 = 0x0000;
const SIGNATURE: [u8; 4] = *b"QEMU";
const DIRECTORY_ITEM: u16 = 0x0019;
const NAME_LENGTH: usize = 56;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FwCfgError {
    NoDevice,
    NotFound,
    TooLong(u32),
    NotText,
}

impl fmt::Display for FwCfgError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => write!(formatter, "no fw_cfg device"),
            Self::NotFound => write!(formatter, "no such fw_cfg item"),
            Self::TooLong(size) => write!(formatter, "fw_cfg item has {size} bytes"),
            Self::NotText => write!(formatter, "fw_cfg item is not UTF-8"),
        }
    }
}

/// Reads the item called `name` into `buffer` and returns the filled part as text.
pub fn read_text<'a>(
    device: &impl Registers,
    name: &str,
    buffer: &'a mut [u8],
) -> Result<&'a str, FwCfgError> {
    device.select(SIGNATURE_ITEM);
    if read_array(device) != SIGNATURE {
        return Err(FwCfgError::NoDevice);
    }
    let (item, size) = find(device, name).ok_or(FwCfgError::NotFound)?;
    let contents = buffer.get_mut(..size as usize).ok_or(FwCfgError::TooLong(size))?;
    device.select(item);
    contents.fill_with(|| device.read());
    core::str::from_utf8(contents).map_err(|_| FwCfgError::NotText)
}

/// Returns the selector and the size of a named item. Directory numbers are big endian.
fn find(device: &impl Registers, name: &str) -> Option<(u16, u32)> {
    device.select(DIRECTORY_ITEM);
    let count = u32::from_be_bytes(read_array(device));
    (0..count).find_map(|_| {
        let size = u32::from_be_bytes(read_array(device));
        let item = u16::from_be_bytes(read_array(device));
        let _reserved: [u8; 2] = read_array(device);
        let padded_name: [u8; NAME_LENGTH] = read_array(device);
        let entry_name = padded_name.split(|&byte| byte == 0).next()?;
        (entry_name == name.as_bytes()).then_some((item, size))
    })
}

fn read_array<const LENGTH: usize>(device: &impl Registers) -> [u8; LENGTH] {
    core::array::from_fn(|_| device.read())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::HashMap;

    struct FakeDevice {
        items: HashMap<u16, Vec<u8>>,
        selected: Cell<u16>,
        position: Cell<usize>,
    }

    impl Registers for FakeDevice {
        fn select(&self, item: u16) {
            self.selected.set(item);
            self.position.set(0);
        }

        fn read(&self) -> u8 {
            let position = self.position.replace(self.position.get() + 1);
            let item = self.items.get(&self.selected.get());
            item.and_then(|bytes| bytes.get(position)).copied().unwrap_or(0)
        }
    }

    fn device(files: &[(&str, &[u8])]) -> FakeDevice {
        const FIRST_FILE: u16 = 0x20;
        let mut directory = (files.len() as u32).to_be_bytes().to_vec();
        let mut items = HashMap::from([(SIGNATURE_ITEM, SIGNATURE.to_vec())]);
        for (item, (name, contents)) in (FIRST_FILE..).zip(files) {
            directory.extend((contents.len() as u32).to_be_bytes());
            directory.extend(item.to_be_bytes());
            directory.extend([0; 2]);
            directory.extend(name.as_bytes());
            directory.resize(directory.len() + NAME_LENGTH - name.len(), 0);
            items.insert(item, contents.to_vec());
        }
        items.insert(DIRECTORY_ITEM, directory);
        FakeDevice { items, selected: Cell::new(0), position: Cell::new(0) }
    }

    fn read(device: &FakeDevice, name: &str) -> Result<String, FwCfgError> {
        read_text(device, name, &mut [0xff; 8]).map(str::to_owned)
    }

    #[test]
    fn an_item_is_found_by_its_whole_name() {
        let device = device(&[("opt/a/test-2", b"no"), ("opt/a/test", b"nmi"), ("opt/a", b"")]);
        assert_eq!(read(&device, "opt/a/test"), Ok("nmi".to_owned()));
        assert_eq!(read(&device, "opt/a"), Ok(String::new()));
        assert_eq!(read(&device, "opt/a/tes"), Err(FwCfgError::NotFound));
    }

    #[test]
    fn unusable_contents_are_refused() {
        let device = device(&[("full", b"12345678"), ("long", b"123456789"), ("raw", b"\xff")]);
        assert_eq!(read(&device, "full"), Ok("12345678".to_owned()));
        assert_eq!(read(&device, "long"), Err(FwCfgError::TooLong(9)));
        assert_eq!(read(&device, "raw"), Err(FwCfgError::NotText));
    }

    #[test]
    fn the_signature_is_checked_first() {
        let mut device = device(&[("a", b"b")]);
        device.items.insert(SIGNATURE_ITEM, vec![0xff; 4]);
        assert_eq!(read(&device, "a"), Err(FwCfgError::NoDevice));
    }
}
