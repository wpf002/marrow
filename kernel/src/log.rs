//! Kernel log on the serial port and, once attached, the screen.

use crate::arch;
use crate::console::{CellBuffer, Console, MAX_COLUMNS, MAX_ROWS, ScreenTooSmall};
use crate::framebuffer::Framebuffer;
use crate::serial::{Registers, Uart, UartAbsent};
use crate::sync::SpinLock;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy)]
pub enum Level {
    Info,
    Error,
}

impl Level {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Info => "[info] ",
            Self::Error => "[error] ",
        }
    }
}

#[macro_export]
macro_rules! info {
    ($($argument:tt)*) => {
        $crate::log::write($crate::log::Level::Info, format_args!($($argument)*))
    };
}

#[macro_export]
macro_rules! error {
    ($($argument:tt)*) => {
        $crate::log::write($crate::log::Level::Error, format_args!($($argument)*))
    };
}

struct Com1;

impl Com1 {
    const BASE_PORT: u16 = 0x3f8;
}

impl Registers for Com1 {
    fn read(&self, offset: u16) -> u8 {
        // SAFETY: COM1's ports are used only by this module, and a UART doesn't access memory.
        unsafe { arch::read_port(Self::BASE_PORT + offset) }
    }

    fn write(&self, offset: u16, value: u8) {
        // SAFETY: as for `read`.
        unsafe { arch::write_port(Self::BASE_PORT + offset, value) }
    }
}

struct Outputs {
    serial: Option<Uart<Com1>>,
    screen: Option<Console<'static>>,
}

impl Write for Outputs {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if let Some(serial) = &mut self.serial {
            serial.write_str(text)?;
        }
        if let Some(screen) = &mut self.screen {
            screen.write_str(text)?;
        }
        Ok(())
    }
}

static OUTPUTS: SpinLock<Outputs> = SpinLock::new(Outputs { serial: None, screen: None });
static SCREEN_CELLS: SpinLock<CellBuffer> = SpinLock::new([0; MAX_COLUMNS * MAX_ROWS]);
static PANICKING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachError {
    AlreadyAttached,
    ScreenTooSmall,
}

pub fn attach_serial() -> Result<(), UartAbsent> {
    let uart = Uart::new(Com1)?;
    OUTPUTS.lock().serial = Some(uart);
    Ok(())
}

/// Clears the screen and sends all later log lines to it as well.
pub fn attach_screen(framebuffer: Framebuffer) -> Result<(), AttachError> {
    let cells = SCREEN_CELLS.try_lock().ok_or(AttachError::AlreadyAttached)?.leak();
    let console =
        Console::new(framebuffer, cells).map_err(|ScreenTooSmall| AttachError::ScreenTooSmall)?;
    OUTPUTS.lock().screen = Some(console);
    Ok(())
}

/// Use through [`info!`](crate::info) and [`error!`](crate::error). Formatting an argument must
/// not log, because the outputs are locked meanwhile.
pub fn write(level: Level, message: fmt::Arguments) {
    write_line(&mut *OUTPUTS.lock(), level.prefix(), message);
}

/// Writes a line without a level to the screen only.
pub fn write_to_screen(message: fmt::Arguments) {
    if let Some(screen) = &mut OUTPUTS.lock().screen {
        write_line(screen, "", message);
    }
}

pub fn write_to_serial(level: Level, message: fmt::Arguments) {
    if let Some(serial) = &mut OUTPUTS.lock().serial {
        write_line(serial, level.prefix(), message);
    }
}

fn write_line(output: &mut impl Write, prefix: &str, message: fmt::Arguments) {
    // The outputs never fail, so an error comes from a `Display` implementation in `message`.
    if writeln!(output, "{prefix}{message}").is_err() {
        output.write_str(" (message could not be formatted)\n").expect("log outputs never fail");
    }
}

/// Reports a panic and stops the CPU. The interrupted code may hold the output lock and will never
/// release it, so this uses a UART handle of its own and skips the screen if the lock is taken.
pub fn report_panic(info: &PanicInfo) -> ! {
    arch::disable_interrupts();
    if PANICKING.swap(true, Ordering::Relaxed) {
        arch::halt_forever();
    }
    if let Ok(mut serial) = Uart::new(Com1) {
        write_panic(&mut serial, info);
    }
    if let Some(mut outputs) = OUTPUTS.try_lock()
        && let Some(screen) = &mut outputs.screen
    {
        write_panic(screen, info);
    }
    arch::halt_forever()
}

/// Starts with a line break because the panic may have cut off another line.
fn write_panic(output: &mut impl Write, info: &PanicInfo) {
    match info.location() {
        Some(location) => {
            write_line(output, "\n[panic] ", format_args!("{location}: {}", info.message()));
        }
        None => write_line(output, "\n[panic] ", format_args!("{}", info.message())),
    }
}
