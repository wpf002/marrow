//! Links the kernel at the address the loader maps it to and embeds the user programs.

use bootinfo::layout;
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{self, PathBuf};
use usertests::TEST_PROGRAMS;

const LINKER_SCRIPT: &str = "linker.ld";
/// The directory with the ELF files of the programs. The Makefile sets it.
const PROGRAMS_VARIABLE: &str = "MARROW_PROGRAMS";
/// Relative to this package. This is where cargo puts them unless told otherwise.
const DEFAULT_PROGRAMS: &str = "../target/x86_64-unknown-none/release";
const RELEASED_PROGRAMS: [&str; 1] = ["hello"];

fn main() {
    println!("cargo:rerun-if-changed={LINKER_SCRIPT}");
    println!("cargo:rerun-if-env-changed={PROGRAMS_VARIABLE}");
    if cargo_variable("CARGO_CFG_TARGET_OS") != "none" {
        return;
    }
    let directory = cargo_variable("CARGO_MANIFEST_DIR");
    for argument in [
        format!("--defsym=KERNEL_IMAGE_BASE={:#x}", layout::KERNEL_IMAGE_BASE),
        format!("--defsym=PAGE_SIZE={:#x}", layout::PAGE_SIZE),
        format!("--script={directory}/{LINKER_SCRIPT}"),
    ] {
        println!("cargo:rustc-link-arg-bins={argument}");
    }
    embed_programs();
}

/// Writes the list that `src/programs.rs` includes.
fn embed_programs() {
    let directory = env::var_os(PROGRAMS_VARIABLE).map_or(DEFAULT_PROGRAMS.into(), PathBuf::from);
    let directory = path::absolute(directory).expect("the path of the programs is not empty");
    let test_programs: &[&str] =
        if env::var_os("CARGO_FEATURE_GUEST_TESTS").is_some() { &TEST_PROGRAMS } else { &[] };
    let mut list = String::from("&[\n");
    for name in RELEASED_PROGRAMS.iter().chain(test_programs) {
        let file = directory.join(name);
        println!("cargo:rerun-if-changed={}", file.display());
        assert!(
            file.is_file(),
            "there is no user program at {}. Run `make build` or `make guest-test-iso`, or set \
             {PROGRAMS_VARIABLE} to the directory with the programs",
            file.display()
        );
        writeln!(list, "Program {{ name: {name:?}, file: include_bytes!({file:?}) }},")
            .expect("writing to a string can't fail");
    }
    list.push(']');
    let output = PathBuf::from(cargo_variable("OUT_DIR")).join("programs.rs");
    fs::write(&output, list)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", output.display()));
}

fn cargo_variable(name: &str) -> String {
    env::var(name).unwrap_or_else(|error| panic!("cargo sets {name}: {error}"))
}
