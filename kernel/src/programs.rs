//! The user programs in the kernel image. `build.rs` chooses them.

pub struct Program {
    pub name: &'static str,
    /// An ELF executable.
    pub file: &'static [u8],
}

static PROGRAMS: &[Program] = include!(concat!(env!("OUT_DIR"), "/programs.rs"));

pub fn find(name: &str) -> Option<&'static Program> {
    PROGRAMS.iter().find(|program| program.name == name)
}
