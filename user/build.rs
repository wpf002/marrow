//! Links the programs at the address where the kernel accepts them. Every package with programs uses
//! this file as its build script.

use abi::layout;

const LINKER_SCRIPT: &str = include_str!("linker.ld");

fn main() {
    // The script is part of this program, so cargo runs it again after a change.
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").expect("cargo sets CARGO_CFG_TARGET_OS");
    if target_os != "none" {
        return;
    }
    let directory = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let linker_script = format!("{directory}/linker.ld");
    std::fs::write(&linker_script, LINKER_SCRIPT).expect("OUT_DIR can be written");
    for argument in [
        format!("--defsym=IMAGE_START={:#x}", layout::IMAGE_START),
        format!("--defsym=IMAGE_END={:#x}", layout::IMAGE_END),
        format!("--defsym=PAGE_SIZE={:#x}", layout::PAGE_SIZE),
        format!("--script={linker_script}"),
        // The kernel image holds whole program files. The symbols stay, to look up the `rip` that
        // the kernel logs when it ends a process.
        "--strip-debug".to_owned(),
    ] {
        println!("cargo:rustc-link-arg-bins={argument}");
    }
}
