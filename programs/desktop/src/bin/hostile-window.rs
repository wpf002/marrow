//! A window that does what the file `mode` in the current directory says, for the tests.
#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
extern crate alloc;

#[cfg(target_os = "none")]
mod program {
    use abi::Error;
    use core::mem::ManuallyDrop;
    use desktop::window::{Event, Window};
    use graphics::Rectangle;
    use graphics::palette::{BONE, MARROW};
    use user::arguments::Arguments;
    use user::channel::Channel;
    use user::filesystem::open_to_read;
    use user::output::{Output, OutputFailed};
    use windows::{Title, ToDesktop};

    const SIZE: (i32, i32) = (300, 200);

    /// Opens a window and draws it once.
    fn show() -> Result<Window, Error> {
        let mut window = Window::open("Hostile", SIZE, SIZE)?;
        window.wait_unless(false)?;
        while window.next_event()?.is_some() {}
        window.show(|canvas, _| canvas.fill(canvas.bounds(), BONE))?;
        Ok(window)
    }

    /// Sends as fast as the desktop takes messages, and forever.
    fn flood(channel: &Channel, bytes: &[u8]) -> Result<(), Error> {
        loop {
            match channel.send(bytes, None) {
                Ok(()) | Err(Error::WouldBlock) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Draws a new frame as soon as the last one is on the screen.
    fn draw_forever(window: &mut Window) -> Result<(), Error> {
        let mut is_light = false;
        loop {
            window.wait_unless(false)?;
            while let Some(event) = window.next_event()? {
                if event == Event::Close {
                    return Ok(());
                }
            }
            window.damage(Rectangle::new(0, 0, i32::MAX, i32::MAX));
            let color = if is_light { BONE } else { MARROW };
            window.show(|canvas, _| canvas.fill(canvas.bounds(), color))?;
            is_light = !is_light;
        }
    }

    fn run(mode: &[u8]) -> Result<(), Error> {
        let mut window = show()?;
        // The window owns the descriptor and closes it.
        let channel = ManuallyDrop::new(Channel::from_descriptor(0));
        match mode {
            b"garbage" => channel.send(&[0xff; 128], None)?,
            b"titles" => {
                flood(&channel, ToDesktop::Title(Title::new("Hostile")).encode().as_bytes())?
            }
            b"damage" => {
                let area = Rectangle::new(0, 0, 100, 100);
                flood(&channel, ToDesktop::Damage { area, number: 0 }.encode().as_bytes())?;
            }
            b"draw" => draw_forever(&mut window)?,
            b"crash" => panic!("asked to crash"),
            // Takes no messages, and so never answers.
            _ => user::system::sleep(core::time::Duration::MAX),
        }
        Ok(())
    }

    fn main(_: &Arguments, _: &mut Output) -> Result<u8, OutputFailed> {
        let mut mode = [0; 16];
        let length = open_to_read("mode").and_then(|file| file.read_all(&mut mode)).unwrap_or(0);
        // How it ends is what the test looks at.
        Ok(u8::from(run(mode[..length].trim_ascii()).is_err()))
    }

    user::program!(main);
}

user::host_main!();
