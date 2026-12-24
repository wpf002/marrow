#![cfg_attr(target_os = "none", no_std, no_main)]

#[cfg(target_os = "none")]
mod entry {
    use bootinfo::BootInfo;
    use core::panic::PanicInfo;

    // SAFETY: no other symbol in the image is called `_start`; the linker script names it as the
    // entry point.
    #[unsafe(no_mangle)]
    extern "sysv64" fn _start(boot_info: *const BootInfo) -> ! {
        // SAFETY: only the loader calls this function, once, in the state described in `bootinfo`.
        unsafe { kernel::boot::run(boot_info) }
    }

    #[panic_handler]
    fn panic(info: &PanicInfo) -> ! {
        kernel::log::report_panic(info)
    }
}

#[cfg(not(target_os = "none"))]
fn main() -> std::process::ExitCode {
    eprintln!("kernel: build with --target x86_64-unknown-none and start it from the loader");
    std::process::ExitCode::FAILURE
}
