use alloc::vec::Vec;

use crate::error::OutOfMemory;

/// A vector of `length` equal elements. A lack of memory is an error and doesn't stop the program.
pub(crate) fn filled<T: Clone>(length: usize, element: T) -> Result<Vec<T>, OutOfMemory> {
    let mut elements = Vec::new();
    elements.try_reserve_exact(length).map_err(|_| OutOfMemory)?;
    elements.resize(length, element);
    Ok(elements)
}
