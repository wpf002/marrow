//! Kernel log on the serial port and, once attached, the screen. Interrupt handlers must not log,
//! because the code they interrupt may hold the outputs. They can only panic.

use crate::arch;
use crate::arch::exception::Exception;
use crate::console::{CellBuffer, Console, MAX_COLUMNS, MAX_ROWS, ScreenTooSmall};
use crate::framebuffer::{Framebuffer, InvalidFramebuffer};
use crate::serial::{Registers, Uart, UartAbsent};
use crate::sync::{SpinLock, ThreadLock};
use ::terminal::output::NEW_LINE;
use bootinfo::FramebufferInfo;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy)]
pub enum Level {
    Info,
    /// Something doesn't work, and the kernel goes on without it.
    Warning,
    Error,
    /// Text from a program.
    User,
    #[cfg(feature = "guest-tests")]
    Test,
}

impl Level {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Info => "[info] ",
            Self::Warning => "[warning] ",
            Self::Error => "[error] ",
            Self::User => "[user] ",
            #[cfg(feature = "guest-tests")]
            Self::Test => "[test] ",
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
macro_rules! warning {
    ($($argument:tt)*) => {
        $crate::log::write($crate::log::Level::Warning, format_args!($($argument)*))
    };
}

#[macro_export]
macro_rules! error {
    ($($argument:tt)*) => {
        $crate::log::write($crate::log::Level::Error, format_args!($($argument)*))
    };
}

/// The registers of the first serial port. Sending is up to this module, and receiving to the terminal.
pub struct Com1;

impl Com1 {
    const BASE_PORT: u16 = 0x3f8;
}

impl Registers for Com1 {
    fn read(&self, offset: u16) -> u8 {
        // SAFETY: COM1's ports are used only through this type, and a UART doesn't access memory.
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
    /// Whether a program has the screen. The console then keeps its text, and later text goes only to
    /// the serial port.
    is_screen_lent: bool,
    /// Whether the terminal has begun a row that isn't complete.
    has_open_row: bool,
    /// Where lines of the levels `Info` and `User` go.
    shows_everything: bool,
}

impl Outputs {
    const NONE: Self = Self {
        serial: None,
        screen: None,
        is_screen_lent: false,
        has_open_row: false,
        shows_everything: true,
    };

    /// The screen, unless a program has it.
    fn own_screen(&mut self) -> Option<&mut Console<'static>> {
        self.screen.as_mut().filter(|_| !self.is_screen_lent)
    }

    /// Lets the next line of the kernel start in a row of its own.
    fn end_open_row(&mut self) {
        if core::mem::take(&mut self.has_open_row) {
            self.write_str("\n").expect("log outputs never fail");
        }
    }
}

impl Write for Outputs {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if let Some(serial) = &mut self.serial {
            serial.write_str(text)?;
        }
        if let Some(screen) = self.own_screen() {
            screen.write_str(text)?;
        }
        Ok(())
    }
}

/// A line takes milliseconds on a real UART, so interrupts stay enabled while this is held.
static OUTPUTS: ThreadLock<Outputs> = ThreadLock::new(Outputs::NONE);
static SCREEN_CELLS: SpinLock<CellBuffer> = SpinLock::new([0; MAX_COLUMNS * MAX_ROWS]);

/// What a panic needs to draw on the screen while the interrupted code holds [`OUTPUTS`].
static SCREEN_INFO: SpinLock<Option<FramebufferInfo>> = SpinLock::new(None);
static PANIC_CELLS: SpinLock<CellBuffer> = SpinLock::new([0; MAX_COLUMNS * MAX_ROWS]);
/// One of the `REPORT` constants. It only moves forward.
static REPORT_PROGRESS: AtomicU8 = AtomicU8::new(REPORT_NONE);
const REPORT_NONE: u8 = 0;
const REPORT_RUNNING: u8 = 1;
/// A second fatal error struck during the report of the first.
const REPORT_NESTED: u8 = 2;
/// The first error is out on serial and on the screen, except for the closing line on serial. Set
/// before that line, so that a later NMI is never reported as a second error.
const REPORT_COMPLETE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachError {
    AlreadyAttached,
    InvalidFramebuffer,
    ScreenTooSmall,
}

pub fn attach_serial() -> Result<(), UartAbsent> {
    let uart = Uart::new(Com1)?;
    OUTPUTS.lock().serial = Some(uart);
    Ok(())
}

/// Clears the screen and sends all later log lines to it as well.
///
/// # Safety
/// If `info` is consistent, `byte_length` bytes at its virtual address must stay mapped and
/// writable for good, and nothing outside this module may access them.
pub unsafe fn attach_screen(info: &FramebufferInfo) -> Result<(), AttachError> {
    // SAFETY: the caller vouches for the memory. The only other `Framebuffer` for it is made in
    // `replacement_screen`, after the last use of this one.
    let framebuffer = unsafe { Framebuffer::new(info) }
        .map_err(|InvalidFramebuffer| AttachError::InvalidFramebuffer)?;
    let cells = SCREEN_CELLS.try_lock().ok_or(AttachError::AlreadyAttached)?.leak();
    *SCREEN_INFO.lock() = Some(*info);
    let console =
        Console::new(framebuffer, cells).map_err(|ScreenTooSmall| AttachError::ScreenTooSmall)?;
    OUTPUTS.lock().screen = Some(console);
    Ok(())
}

/// Use through [`info!`](crate::info) and [`error!`](crate::error). Formatting an argument must
/// not log, because the outputs are locked meanwhile.
pub fn write(level: Level, message: fmt::Arguments) {
    let mut outputs = OUTPUTS.lock();
    outputs.end_open_row();
    let is_for_everyone = !matches!(level, Level::Info | Level::User);
    if outputs.shows_everything || is_for_everyone {
        write_line(&mut *outputs, level.prefix(), message);
    } else if let Some(serial) = &mut outputs.serial {
        write_line(serial, level.prefix(), message);
    }
}

/// Leaves the screen to the terminal, except for warnings and errors.
pub fn finish_boot() {
    OUTPUTS.lock().shows_everything = false;
}

pub fn has_serial() -> bool {
    OUTPUTS.lock().serial.is_some()
}

/// Shows output of the terminal: printable ASCII, tabs, and the bytes in [`terminal::output`].
pub fn write_terminal(bytes: &[u8]) {
    let Some(&last) = bytes.last() else { return };
    let mut outputs = OUTPUTS.lock();
    if let Some(serial) = &mut outputs.serial {
        serial.write_terminal(bytes);
    }
    if let Some(screen) = outputs.own_screen() {
        screen.write_terminal(bytes);
    }
    outputs.has_open_row = last != NEW_LINE;
}

/// Writes a line without a level to the screen only.
pub fn write_to_screen(message: fmt::Arguments) {
    if let Some(screen) = OUTPUTS.lock().own_screen() {
        write_line(screen, "", message);
    }
}

/// Lets a program have the screen until [`take_screen_back`], and returns its width and height. `None`
/// if there is none. Nobody may have it already.
pub fn lend_screen() -> Option<(usize, usize)> {
    let mut outputs = OUTPUTS.lock();
    let framebuffer = outputs.screen.as_mut()?.framebuffer();
    let size = (framebuffer.width(), framebuffer.height());
    outputs.is_screen_lent = true;
    Some(size)
}

pub fn take_screen_back() {
    let mut outputs = OUTPUTS.lock();
    outputs.is_screen_lent = false;
    if let Some(screen) = &mut outputs.screen {
        screen.redraw();
    }
}

/// `None` if no program has the screen. Other threads can't run meanwhile.
pub fn with_lent_screen<Value>(action: impl FnOnce(&mut Framebuffer) -> Value) -> Option<Value> {
    let mut outputs = OUTPUTS.lock();
    if !outputs.is_screen_lent {
        return None;
    }
    outputs.screen.as_mut().map(|screen| action(screen.framebuffer()))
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

/// Runs `action` with the outputs locked, as code interrupted while it logs would leave them.
#[cfg(feature = "guest-tests")]
pub fn with_outputs_locked(action: fn()) {
    let _outputs = OUTPUTS.lock();
    action();
}

pub fn report_panic(info: &PanicInfo) -> ! {
    match info.location() {
        Some(location) => report(format_args!("[panic] {location}: {}", info.message())),
        None => report(format_args!("[panic] {}", info.message())),
    }
}

pub fn report_exception(exception: &Exception) -> ! {
    report(format_args!("{exception}"))
}

/// Reports a fatal error and stops the CPU. A second one while the first is being reported, such
/// as a stack overflow in the formatting code, goes to serial only. A third stops the CPU at once,
/// and so does one after a complete report, such as an NMI that wakes the halted CPU.
///
/// The interrupted code may hold any lock and will never release it, so this waits for none and
/// uses a UART handle of its own.
fn report(message: fmt::Arguments) -> ! {
    arch::disable_interrupts();
    if advance_report(REPORT_NONE, REPORT_RUNNING) {
        report_everywhere(message);
    } else if advance_report(REPORT_RUNNING, REPORT_NESTED) {
        report_nested(message);
    }
    arch::halt_forever()
}

/// Returns false if the progress isn't `from`. One step, because an NMI can strike at any point.
fn advance_report(from: u8, to: u8) -> bool {
    REPORT_PROGRESS.compare_exchange(from, to, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

fn report_everywhere(message: fmt::Arguments) {
    let mut serial = Uart::new(Com1).ok();
    if let Some(serial) = &mut serial {
        write_report(serial, message);
    }
    report_on_screen(message);
    REPORT_PROGRESS.store(REPORT_COMPLETE, Ordering::Relaxed);
    if let Some(serial) = &mut serial {
        write_line(serial, "", format_args!("[panic] halted"));
    }
}

/// Leaves out the screen, because drawing may be what failed.
fn report_nested(message: fmt::Arguments) {
    if let Ok(mut serial) = Uart::new(Com1) {
        write_report(&mut serial, message);
        write_line(&mut serial, "", format_args!("[panic] halted while reporting"));
    }
}

fn report_on_screen(message: fmt::Arguments) {
    if let Some(mut outputs) = OUTPUTS.try_lock()
        && let Some(screen) = &mut outputs.screen
    {
        write_report(screen, message);
    } else if let Some(mut screen) = replacement_screen() {
        write_report(&mut screen, message);
    }
}

/// Clears the screen for a console that shares nothing with the one that the interrupted code may
/// be in the middle of changing. Returns nothing if no usable screen was attached.
fn replacement_screen() -> Option<Console<'static>> {
    let info = (*SCREEN_INFO.try_lock()?)?;
    let cells = PANIC_CELLS.try_lock()?.leak();
    // SAFETY: the caller of `attach_screen` vouched for this memory. The `Framebuffer` made there
    // holds a raw pointer and is never used again, because the code that has it was interrupted
    // for good: only `report` calls this, and it doesn't return.
    let framebuffer = unsafe { Framebuffer::new(&info) }.ok()?;
    Console::new(framebuffer, cells).ok()
}

/// Starts with a line break because the interrupted code may have been writing another line.
fn write_report(output: &mut impl Write, message: fmt::Arguments) {
    write_line(output, "\n", message);
}
