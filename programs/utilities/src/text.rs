//! What the utilities for text compute.

mod count;
mod ends;
mod hex;
mod order;
mod search;

pub use count::Counts;
pub use ends::{FirstLines, LastLines};
pub use hex::{ROW_BYTES, Row};
pub use order::{Order, SortedLines};
pub use search::contains;

/// The allocator has no room for more text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfMemory;
