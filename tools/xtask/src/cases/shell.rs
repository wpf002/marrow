//! The cases for `init`, the shell and the utilities, on the released image.

mod boot;
mod interrupt;
mod keyboard;
mod pipes;

use std::path::Path;

use super::files::RootDisk;
use super::files::root_disk::{Root, add_file, check_file, program_with};
use super::session_case;
use crate::guest::Guest;
use crate::guest::session::Session;
use crate::harness::{DISK_FILE, EarlierBoot, TestCase};
use crate::rig::Rig;

pub use boot::{NO_ROOT_ERROR, boot_without_init};

/// What the terminal sends for a key with Ctrl.
const CONTROL_C: &[u8] = b"\x03";
const CONTROL_D: &[u8] = b"\x04";
const CONTROL_BACKSLASH: &[u8] = b"\x1c";

const UNDEFINED_INSTRUCTION: [u8; 2] = [0x0f, 0x0b];
/// Makes pipes until the kernel refuses one, and then sleeps.
#[rustfmt::skip]
const HOARD_PIPES: [u8; 32] = [
    0x50, // push rax
    0x48, 0x89, 0xe7, // mov rdi, rsp
    0xb8, 26, 0, 0, 0, // mov eax, Call::Pipe
    0x0f, 0x05, // syscall
    0x48, 0x85, 0xc0, // test rax, rax
    0x74, 0xf1, // jz to the first mov
    0x48, 0xc7, 0xc7, 0xff, 0xff, 0xff, 0xff, // mov rdi, -1
    0xb8, 3, 0, 0, 0, // mov eax, Call::Sleep
    0x0f, 0x05, // syscall
    0xeb, 0xf0, // jmp to the second mov
];
/// The length of the longest line that the terminal takes.
const LINE_LIMIT: usize = 1024;

pub fn all() -> impl Iterator<Item = &'static TestCase> {
    boot::ALL.iter().chain(SESSIONS).chain(keyboard::ALL)
}

const SESSIONS: &[TestCase] = &[
    session_case("shell-session", |directory| {
        session_disk(directory, |guest| play(guest, include_str!("shell/session.txt")))
    }),
    session_case("shell-errors", |directory| {
        let image = directory.join(DISK_FILE);
        add_file(&image, "/crash", &program_with(&image, &UNDEFINED_INSTRUCTION)?)?;
        session_disk(directory, exercise_errors)
    }),
    TestCase {
        earlier_boots: &[EarlierBoot::Session(|guest| {
            play(guest, include_str!("shell/before-reboot.txt"))
        })],
        ..session_case("shell-reboot", |directory| {
            let exercise = |guest: &mut Guest| play(guest, include_str!("shell/after-reboot.txt"));
            Ok(Box::new(RootDisk { exercise, ..RootDisk::new(directory, check_kept_files) }))
        })
    },
    session_case("shell-interrupt", |directory| session_disk(directory, interrupt::exercise)),
    session_case("shell-restart", |directory| {
        add_file(&directory.join(DISK_FILE), "/fill", interrupt::FILL_SCRIPT.as_bytes())?;
        session_disk(directory, interrupt::exercise_full_table)
    }),
    session_case("shell-without-pipes", |directory| {
        let image = directory.join(DISK_FILE);
        add_file(&image, "/hoard", &program_with(&image, &HOARD_PIPES)?)?;
        session_disk(directory, |guest| play(guest, include_str!("shell/without-pipes.txt")))
    }),
    TestCase { is_timed: true, ..session_case("shell-pipes", pipes::build) },
];

/// The volume must be consistent at the end.
fn session_disk(
    directory: &Path,
    exercise: fn(&mut Guest) -> Result<(), String>,
) -> Result<Box<dyn Rig>, String> {
    Ok(Box::new(RootDisk { exercise, ..RootDisk::new(directory, |_, _| Ok(())) }))
}

fn play(guest: &mut Guest, transcript: &str) -> Result<(), String> {
    Session::start(guest)?.play(guest, transcript)
}

fn exercise_errors(guest: &mut Guest) -> Result<(), String> {
    const COMMAND: &str = "echo ";
    let mut session = Session::start(guest)?;
    session.play(guest, include_str!("shell/errors.txt"))?;
    // The terminal drops what is typed beyond the limit. The row scrolls, so only the end is known.
    let word = "a".repeat(LINE_LIMIT - COMMAND.len());
    session.send(format!("{COMMAND}{word}{}\r", "b".repeat(100)).as_bytes())?;
    session.expect_end(guest, &format!("\n{word}\n/$ ")).map(drop)
}

fn check_kept_files(root: &mut Root, _directory: &Path) -> Result<(), String> {
    check_file(root, "/notes/list", b"one\ntwo\n")?;
    check_file(root, "/notes/renamed", b"three\n")
}
