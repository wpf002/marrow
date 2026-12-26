//! What the utilities do on MarrowOS.

mod copying;
mod exchange;
mod files;
mod listing;
mod network;
mod processes;
mod text;

pub use copying::{cp, mv};
pub use exchange::{connect, serve};
pub use files::{access, mkdir, pwd, rm, sync};
pub use listing::ls;
pub use network::{lookup, network, ping};
pub use processes::{help, kill, ps, sleep};
pub use text::{cat, echo, grep, head, hexdump, sort, tail, wc, yes};
