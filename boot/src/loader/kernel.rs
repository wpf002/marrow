//! Reads the kernel file and places its segments in memory.

use super::error::LoaderError;
use super::memory::allocate_array;
use alloc::vec;
use alloc::vec::Vec;
use boot::elf::KernelImage;
use uefi::proto::media::file::{File, FileAttribute, FileMode, RegularFile};
use uefi::{CStr16, boot as firmware, cstr16};

const KERNEL_PATH: &CStr16 = cstr16!("\\marrow\\kernel.elf");

/// Reads the kernel from the volume the loader was started from.
pub fn read_file() -> Result<Vec<u8>, LoaderError> {
    let mut volume = firmware::get_image_file_system(firmware::image_handle())
        .map_err(LoaderError::firmware("access the boot volume"))?;
    let mut file = volume
        .open_volume()
        .map_err(LoaderError::firmware("open the boot volume"))?
        .open(KERNEL_PATH, FileMode::Read, FileAttribute::empty())
        .map_err(LoaderError::firmware("open \\marrow\\kernel.elf"))?
        .into_regular_file()
        .ok_or(LoaderError::KernelIsDirectory)?;

    let expected = file_size(&mut file)
        .map_err(LoaderError::firmware("get the size of \\marrow\\kernel.elf"))?;
    let mut contents = vec![0; expected];
    let read =
        file.read(&mut contents).map_err(LoaderError::firmware("read \\marrow\\kernel.elf"))?;
    if read != expected {
        return Err(LoaderError::KernelTruncated { expected, read });
    }
    Ok(contents)
}

fn file_size(file: &mut RegularFile) -> uefi::Result<usize> {
    file.set_position(RegularFile::END_OF_FILE)?;
    let size = file.get_position()?;
    file.set_position(0)?;
    Ok(size as usize)
}

/// Copies the segments to one block of zeroed pages, laid out as in virtual memory.
pub fn load(image: &KernelImage) -> Result<&'static mut [u8], LoaderError> {
    let addresses = image.address_range();
    let memory = allocate_array((addresses.end - addresses.start) as usize, 0)?;
    for segment in &image.segments {
        let offset = (segment.virtual_address - addresses.start) as usize;
        memory[offset..offset + segment.data.len()].copy_from_slice(segment.data);
    }
    Ok(memory)
}
