//! Checks how processes start others, talk to them and end them. The kernel starts it with the number
//! of a scenario. That starts the same program from a file, with an [`actor`]'s role as argument.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
mod actor;
#[cfg(target_os = "none")]
mod calls;
#[cfg(target_os = "none")]
mod desktop;
#[cfg(target_os = "none")]
mod hostile;
#[cfg(target_os = "none")]
mod init;
#[cfg(target_os = "none")]
mod leaks;
#[cfg(target_os = "none")]
mod network;
#[cfg(target_os = "none")]
mod objects;
#[cfg(target_os = "none")]
mod pipes;
#[cfg(target_os = "none")]
mod share;
#[cfg(target_os = "none")]
mod start;
#[cfg(target_os = "none")]
mod stream;
#[cfg(target_os = "none")]
mod terminal;
#[cfg(target_os = "none")]
mod terminate;
#[cfg(target_os = "none")]
mod users;

#[cfg(target_os = "none")]
mod program {
    use super::{
        actor, calls, desktop, hostile, init, leaks, network, objects, pipes, share, start,
        terminal, terminate, users,
    };
    use abi::layout::ARGUMENTS_START;
    use abi::{Error, ExitStatus};
    use user::filesystem::set_current_directory;
    use user::process::{Command, wait};
    use user::system;
    use usertests::processes::{FILE, scenario};

    pub const NONE: u32 = abi::RawStartRequest::NO_DESCRIPTOR;
    pub const SUCCESS: ExitStatus = ExitStatus::Exited(0);

    // SAFETY: no other symbol in the program is called `_start`; the linker script names it as the
    // entry point.
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    extern "sysv64" fn _start(first: u64, second: u64) -> ! {
        // The kernel leaves the stack aligned, and both values in the registers of the parameters.
        core::arch::naked_asm!("xor ebp, ebp", "call {start}", "ud2", start = sym choose)
    }

    extern "sysv64" fn choose(first: u64, second: u64) -> ! {
        if first == ARGUMENTS_START {
            // SAFETY: the kernel has mapped this many bytes there, and nothing writes to them.
            let block = unsafe { core::slice::from_raw_parts(first as *const u8, second as usize) };
            system::exit(actor::play(block))
        }
        assert_eq!(second, 0, "the second register isn't part of a plain argument");
        match first {
            scenario::START => start::run(),
            scenario::PIPES => pipes::run(),
            scenario::PIPES_WITHOUT_MEMORY => pipes::run_without_memory(),
            scenario::TERMINATE => terminate::run(),
            scenario::BOMB => terminate::survive_bomb(),
            scenario::LEAKS => leaks::run(),
            scenario::INIT => init::run(),
            scenario::CALLS => calls::run(),
            scenario::TERMINAL_LINES => terminal::read_lines(),
            scenario::TERMINAL_INTERRUPTED => terminal::read_until_interrupted(),
            scenario::TERMINAL_CHILDREN => terminal::hand_over(),
            scenario::TERMINAL_BACKGROUND => terminal::stay_in_background(),
            scenario::SHARE_OF_TERMINAL => {
                share::beside("flood");
                share::beside("flood-wide");
            }
            scenario::SHARE_OF_LOG => share::beside("log"),
            scenario::TERMINAL_WRITER => terminal::write_much(),
            scenario::DESKTOP_CALLS => {
                hostile::run();
                desktop::run();
            }
            scenario::OBJECTS => objects::run(),
            scenario::USERS => users::run(),
            scenario::NETWORK_CALLS => {
                network::arguments::run();
                network::behavior::run();
            }
            scenario::NETWORK_LEAKS => network::waiting::leave_nothing(),
            scenario::NETWORK_IDLE => network::waiting::cost_nothing(),
            stranger if stranger & scenario::TERMINATE_STRANGER != 0 => {
                terminate::end_stranger(stranger);
            }
            other => panic!("unknown scenario {other}"),
        }
        system::exit(0)
    }

    pub fn command<'a>(role: &'a [&'a str], descriptors: [u32; 3]) -> Command<'a> {
        set_current_directory("/").expect("there is a root filesystem");
        Command::new(FILE, "actor").arguments(role).streams(descriptors)
    }

    pub fn start(role: &[&str], descriptors: [u32; 3]) -> u64 {
        let child = command(role, descriptors).start();
        child.unwrap_or_else(|error| panic!("{role:?} didn't start: {error:?}"))
    }

    pub fn expect_end(child: u64, expected: ExitStatus) {
        assert_eq!(wait(child), Ok(expected), "process {child}");
    }

    /// How an actor passes on an error.
    pub fn failed_with(error: Error) -> ExitStatus {
        ExitStatus::Exited(error as i64 as i32)
    }
}

user::host_main!();
