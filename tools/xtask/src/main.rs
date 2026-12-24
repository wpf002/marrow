//! Host tool that builds the MarrowOS disk image, boots it in QEMU and tests it.

mod args;
mod cases;
mod harness;
mod image;
mod json;
mod ppm;
mod qemu;
mod qmp;
mod screen;
mod serial;

use std::process::ExitCode;

use args::Command;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    match args::parse(std::env::args_os().skip(1))? {
        Command::Help => {
            println!("{}", args::USAGE);
            Ok(())
        }
        Command::Image { loader, kernel, out } => image::build(&loader, &kernel, &out),
        Command::Run { image } => qemu::run_interactive(&image),
        Command::Test(options) => harness::run_all(cases::ALL, &options),
    }
}
