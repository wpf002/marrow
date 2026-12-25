//! Host tool that builds the MarrowOS disk image, boots it in QEMU and tests it.

mod args;
mod cases;
mod evidence;
mod fault;
mod guest;
mod harness;
mod image;
mod json;
mod network_peer;
mod ppm;
mod programs;
mod qemu;
mod qmp;
mod rig;
mod run;
mod screen;
mod serial;
mod supervisor;

use std::process::ExitCode;

use args::Command;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    match args::parse(std::env::args_os().skip(1))? {
        Command::Help => {
            println!("{}", args::USAGE);
        }
        Command::Image { loader, kernel, out } => image::build(&loader, &kernel, &out)?,
        Command::Run { image } => run::run_interactive(&image)?,
        Command::Test(options) => harness::run_all(cases::all(), &options)?,
        Command::CheckPrograms { released_kernel, guest_test_kernel, programs } => {
            programs::check(&released_kernel, &guest_test_kernel, &programs)?;
        }
        Command::Supervise { program, arguments } => return supervisor::run(program, arguments),
    }
    Ok(ExitCode::SUCCESS)
}
