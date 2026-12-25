//! Links the programs at the address where the kernel accepts them.

use abi::layout;

const LINKER_SCRIPT: &str = "linker.ld";

fn main() {
    println!("cargo:rerun-if-changed={LINKER_SCRIPT}");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").expect("cargo sets CARGO_CFG_TARGET_OS");
    if target_os != "none" {
        return;
    }
    let directory = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    for argument in [
        format!("--defsym=IMAGE_START={:#x}", layout::IMAGE_START),
        format!("--defsym=IMAGE_END={:#x}", layout::IMAGE_END),
        format!("--defsym=PAGE_SIZE={:#x}", layout::PAGE_SIZE),
        format!("--script={directory}/{LINKER_SCRIPT}"),
        // The kernel image holds whole program files. The symbols stay, to look up the `rip` that
        // the kernel logs when it ends a process.
        "--strip-debug".to_owned(),
    ] {
        println!("cargo:rustc-link-arg-bins={argument}");
    }
}
