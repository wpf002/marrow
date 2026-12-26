//! The windows of the desktop without anything that needs the kernel: the messages between a program
//! and the desktop, the checks on them, the rules for stacking, focus, moving and resizing, and how
//! all of it is drawn.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod client;
mod compose;
mod grab;
pub mod keys;
mod message;
mod metrics;
mod panel;
mod stack;
mod title;

pub use client::{Broken, Client, Request};
pub use compose::{Scene, compose};
pub use grab::{Grab, GrabKind};
pub use message::{MESSAGE_BYTES, Packet, ToDesktop, ToProgram};
pub use metrics::Metrics;
pub use panel::{Panel, PanelItem};
pub use stack::{Edges, Hit, Part, Stack, Window, WindowId};
pub use title::{TITLE_BYTES, Title};
