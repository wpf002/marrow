//! Page allocations that outlive the loader.

use super::error::LoaderError;
use boot::regions::Claim;
use bootinfo::RegionKind;
use bootinfo::layout::PAGE_SIZE;
use core::slice;
use uefi::boot::{self as firmware, AllocateType, MemoryType};

/// Allocates whole pages holding `count` copies of `fill`. They are never freed, because they
/// belong to the kernel from then on.
pub fn allocate_array<Item: Copy>(
    count: usize,
    fill: Item,
) -> Result<&'static mut [Item], LoaderError> {
    const { assert!(align_of::<Item>() <= PAGE_SIZE as usize) };
    let page_count = (count * size_of::<Item>()).div_ceil(PAGE_SIZE as usize);
    let start =
        firmware::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, page_count)
            .map_err(LoaderError::firmware("allocate memory"))?
            .cast::<Item>();
    for index in 0..count {
        // SAFETY: `index` is within the pages just allocated, which are aligned for `Item`.
        unsafe { start.add(index).write(fill) };
    }
    // SAFETY: the loop initialised all `count` items, and nothing else refers to the pages or
    // ever frees them.
    Ok(unsafe { slice::from_raw_parts_mut(start.as_ptr(), count) })
}

/// The firmware identity maps memory, so an address is also a physical address.
pub fn physical_address<Item>(items: &[Item]) -> u64 {
    items.as_ptr() as u64
}

/// Claims the pages behind `items` so the kernel doesn't treat them as free.
pub fn loader_claim<Item>(items: &[Item]) -> Claim {
    Claim::from_bytes(physical_address(items), size_of_val(items) as u64, RegionKind::Loader)
}
