//! The compositor, the window manager and the login screen.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
mod accounts;
#[cfg(target_os = "none")]
mod connection;
#[cfg(target_os = "none")]
mod input;
#[cfg(target_os = "none")]
mod questions;
#[cfg(target_os = "none")]
mod screen;
#[cfg(target_os = "none")]
mod session;
#[cfg(target_os = "none")]
mod state;

#[cfg(target_os = "none")]
mod program {
    use crate::screen::Screen;
    use crate::state::Desktop;
    use abi::Error;
    use user::arguments::Arguments;
    use user::output::{Output, OutputFailed};
    use user::{error_line, message};

    /// `init` doesn't start the desktop again after this.
    const NO_SCREEN: u8 = 3;

    fn main(_: &Arguments, _: &mut Output) -> Result<u8, OutputFailed> {
        let screen = match Screen::open() {
            Ok(screen) => screen,
            Err(Error::NotFound) => return Ok(NO_SCREEN),
            Err(error) => {
                error_line!("desktop: the screen: {}", message::describe(error));
                return Ok(1);
            }
        };
        let result = Desktop::new(screen).and_then(|mut desktop| desktop.run());
        Ok(match result {
            Ok(()) => 0,
            Err(error) => {
                error_line!("desktop: {}", message::describe(error));
                1
            }
        })
    }

    user::program!(main);
}

user::host_main!();
