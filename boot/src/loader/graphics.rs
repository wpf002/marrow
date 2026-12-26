//! Finds a display with a linear framebuffer and sets its mode.

use super::error::LoaderError;
use super::serial::log;
use alloc::vec::Vec;
use boot::display::{DisplayMode, ModeChoice, choose_mode};
use boot::plan::framebuffer_address;
use bootinfo::{FramebufferInfo, PixelFormat};
use uefi::Handle;
use uefi::boot::{self as firmware, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::console::gop::{self, GraphicsOutput, Mode, ModeInfo};

/// Takes the first display that has a usable mode. Firmware may list displays without one, such
/// as a virtual display that mirrors to several physical ones. `None` if no display can be used.
/// The system then runs on the serial port alone.
pub fn select_framebuffer() -> Option<FramebufferInfo> {
    let handles = match firmware::find_handles::<GraphicsOutput>() {
        Ok(handles) => handles,
        Err(error) => {
            log!("no display: {}", error.status());
            return None;
        }
    };
    handles.into_iter().find_map(|handle| match prepare_display(handle) {
        Ok(framebuffer) => Some(framebuffer),
        Err(error) => {
            log!("display left out: {error}");
            None
        }
    })
}

fn prepare_display(handle: Handle) -> Result<FramebufferInfo, LoaderError> {
    let mut display = open_display(handle).map_err(LoaderError::firmware("open the display"))?;
    set_drawable_mode(&mut display)?;
    describe_framebuffer(&mut display)
}

fn open_display(handle: Handle) -> uefi::Result<ScopedProtocol<GraphicsOutput>> {
    let agent = firmware::image_handle();
    let params = OpenProtocolParams { handle, agent, controller: None };
    // SAFETY: nothing in the loader uninstalls protocols or uses the display at the same time.
    // Exclusive access would detach the firmware console, hiding later error messages.
    unsafe { firmware::open_protocol(params, OpenProtocolAttributes::GetProtocol) }
}

fn set_drawable_mode(display: &mut GraphicsOutput) -> Result<(), LoaderError> {
    let modes: Vec<Mode> = display.modes().collect();
    let available: Vec<DisplayMode> = modes.iter().map(|mode| describe_mode(mode.info())).collect();
    match choose_mode(&describe_mode(&display.current_mode_info()), &available) {
        None => Err(LoaderError::NoLinearFramebuffer),
        Some(ModeChoice::KeepCurrent) => Ok(()),
        Some(ModeChoice::Switch(index)) => {
            display.set_mode(&modes[index]).map_err(LoaderError::firmware("set the display mode"))
        }
    }
}

fn describe_mode(info: &ModeInfo) -> DisplayMode {
    let (width, height) = info.resolution();
    let pixel_format = match info.pixel_format() {
        gop::PixelFormat::Rgb => Some(PixelFormat::Rgbx),
        gop::PixelFormat::Bgr => Some(PixelFormat::Bgrx),
        gop::PixelFormat::Bitmask | gop::PixelFormat::BltOnly => None,
    };
    DisplayMode { width, height, stride: info.stride(), pixel_format }
}

fn describe_framebuffer(display: &mut GraphicsOutput) -> Result<FramebufferInfo, LoaderError> {
    let mode = describe_mode(&display.current_mode_info());
    let Some(pixel_format) = mode.pixel_format else {
        return Err(LoaderError::NoLinearFramebuffer);
    };
    let mut memory = display.frame_buffer();
    let address = memory.as_mut_ptr() as u64;
    let byte_length = memory.size() as u64;
    let info = FramebufferInfo::new(
        address,
        framebuffer_address(address),
        byte_length,
        // The firmware reports these as 32-bit values, so nothing is cut off.
        (mode.width as u32, mode.height as u32, mode.stride as u32),
        pixel_format,
    );
    if address == 0 || !info.is_consistent() {
        return Err(LoaderError::InconsistentFramebuffer { address, byte_length });
    }
    log!(
        "display {}x{} stride {} {pixel_format:?} at {address:#x}, {byte_length:#x} bytes",
        info.width,
        info.height,
        info.stride
    );
    Ok(info)
}
