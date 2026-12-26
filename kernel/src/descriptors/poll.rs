//! What a program can do with a descriptor without a wait.

use super::Descriptor;
use super::pipe::End;
use super::{channel_readiness, display, pipe_readiness};
use crate::terminal;
use abi::Readiness;

pub fn is_pollable(descriptor: Descriptor) -> bool {
    !matches!(descriptor, Descriptor::File(_) | Descriptor::Socket(_) | Descriptor::SharedMemory(_))
}

/// Nothing for kinds that aren't [pollable](is_pollable).
pub fn readiness(descriptor: Descriptor) -> Readiness {
    match descriptor {
        Descriptor::Terminal(id) => terminal::readiness(id),
        Descriptor::TerminalWindow(id) => terminal::window_readiness(id),
        Descriptor::PipeReader(id) => pipe_readiness(id, End::Reader),
        Descriptor::PipeWriter(id) => pipe_readiness(id, End::Writer),
        Descriptor::Channel(end) => channel_readiness(end),
        Descriptor::Display => display::readiness(),
        Descriptor::File(_) | Descriptor::Socket(_) | Descriptor::SharedMemory(_) => {
            Readiness::NONE
        }
    }
}
