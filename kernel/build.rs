//! Links the kernel at the address the loader maps it to.

use bootinfo::layout;

const LINKER_SCRIPT: &str = "linker.ld";

fn main() {
    println!("cargo:rerun-if-changed={LINKER_SCRIPT}");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").expect("cargo sets CARGO_CFG_TARGET_OS");
    if target_os != "none" {
        return;
    }
    let directory = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    for argument in [
        format!("--defsym=KERNEL_IMAGE_BASE={:#x}", layout::KERNEL_IMAGE_BASE),
        format!("--defsym=PAGE_SIZE={:#x}", layout::PAGE_SIZE),
        format!("--script={directory}/{LINKER_SCRIPT}"),
    ] {
        println!("cargo:rustc-link-arg-bins={argument}");
    }
}
