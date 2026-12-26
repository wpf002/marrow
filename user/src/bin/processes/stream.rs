//! What a program has as descriptor 0, 1 or 2, which it may use without owning it.

use abi::{Call, Error};
use user::system::call;

#[derive(Clone, Copy)]
pub struct Stream(pub u64);

impl Stream {
    pub fn read(self, buffer: &mut [u8]) -> Result<usize, Error> {
        let arguments = [self.0, buffer.as_mut_ptr() as u64, buffer.len() as u64];
        // SAFETY: the kernel writes only to the buffer, which is borrowed for this alone.
        unsafe { call(Call::Read, arguments) }.map(|count| count as usize)
    }

    pub fn write_all(self, mut data: &[u8]) -> Result<(), Error> {
        while !data.is_empty() {
            // SAFETY: the kernel only reads the data.
            let count =
                unsafe { call(Call::Write, [self.0, data.as_ptr() as u64, data.len() as u64]) }?;
            data = &data[count as usize..];
        }
        Ok(())
    }
}
