//! The file browser.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
mod browser;
#[cfg(target_os = "none")]
mod folder;
#[cfg(target_os = "none")]
mod job;
#[cfg(target_os = "none")]
mod requests;
#[cfg(target_os = "none")]
mod viewer;

#[cfg(target_os = "none")]
mod program {
    use crate::browser::Browser;
    use abi::Error;
    use desktop::window::{Event, Window};
    use user::arguments::Arguments;
    use user::output::{Output, OutputFailed};
    use user::{error_line, message};

    const SIZE: (i32, i32) = (640, 420);
    /// Every dialog fits into this.
    const MINIMUM: (i32, i32) = (560, 260);

    fn run() -> Result<(), Error> {
        let mut window = Window::open("Files", SIZE, MINIMUM)?;
        let mut browser = Browser::new();
        loop {
            window.wait_unless(browser.is_working())?;
            while let Some(event) = window.next_event()? {
                if event == Event::Close {
                    return Ok(());
                }
                browser.handle(event, &mut window)?;
            }
            browser.work(&mut window);
            window.show(|canvas, scale| browser.draw(canvas, scale))?;
        }
    }

    fn main(_: &Arguments, _: &mut Output) -> Result<u8, OutputFailed> {
        match run() {
            Ok(()) | Err(Error::BrokenPipe) => Ok(0),
            Err(error) => {
                error_line!("files: {}", message::describe(error));
                Ok(1)
            }
        }
    }

    user::program!(main);
}

user::host_main!();
