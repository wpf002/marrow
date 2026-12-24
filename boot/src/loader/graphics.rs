//! Finds a display with a linear framebuffer and sets its mode.

use super::error::LoaderError;
use super::serial::log;
use alloc::vec::Vec;
use boot::display::{DisplayMode, ModeChoice, choose_mode};
use boot::plan::framebuffer_address;
use bootinfo::{FramebufferInfo, PixelFormat};
use uefi::boot::{self as firmware, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::console::gop::{self, GraphicsOutput, Mode, ModeInfo};
use uefi::{Handle, Status};

/// Takes the first display that has a usable mode. Firmware may list displays without one, such
/// as a virtual display that mirrors to several physical ones.
pub fn select_framebuffer() -> Result<FramebufferInfo, LoaderError> {
    let handles = match firmware::find_handles::<GraphicsOutput>() {
        Err(error) if error.status() == Status::NOT_FOUND => Vec::new(),
        result => result.map_err(LoaderError::firmware("list displays"))?,
    };
    for handle in handles {
        let mut display = open_display(handle).map_err(LoaderError::firmware("open a display"))?;
        if set_drawable_mode(&mut display)? {
            return describe_framebuffer(&mut display);
        }
    }
    Err(LoaderError::NoLinearFramebuffer)
}

fn open_display(handle: Handle) -> uefi::Result<ScopedProtocol<GraphicsOutput>> {
    let agent = firmware::image_handle();
    let params = OpenProtocolParams { handle, agent, controller: None };
    // SAFETY: nothing in the loader uninstalls protocols or uses the display at the same time.
    // Exclusive access would detach the firmware console, hiding later error messages.
    unsafe { firmware::open_protocol(params, OpenProtocolAttributes::GetProtocol) }
}

/// Returns false if the display has no mode the kernel can draw in.
fn set_drawable_mode(display: &mut GraphicsOutput) -> Result<bool, LoaderError> {
    let modes: Vec<Mode> = display.modes().collect();
    let available: Vec<DisplayMode> = modes.iter().map(|mode| describe_mode(mode.info())).collect();
    match choose_mode(&describe_mode(&display.current_mode_info()), &available) {
        None => return Ok(false),
        Some(ModeChoice::KeepCurrent) => {}
        Some(ModeChoice::Switch(index)) => display
            .set_mode(&modes[index])
            .map_err(LoaderError::firmware("set the display mode"))?,
    }
    Ok(true)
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
