//! What the utilities do on MarrowOS.

mod copying;
mod files;
mod listing;
mod processes;
mod text;

pub use copying::{cp, mv};
pub use files::{mkdir, pwd, rm, sync};
pub use listing::ls;
pub use processes::{help, kill, ps, sleep};
pub use text::{cat, echo, grep, head, hexdump, sort, tail, wc, yes};
