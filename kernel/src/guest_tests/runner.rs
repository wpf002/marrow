//! Selects and runs one test.

use super::{
    checks, drivers, faults, files, fw_cfg, input, interrupts, network, process, processes,
    storage, threads, threads_load, threads_waiting, time, user, user_access, user_images,
};
use crate::log::{self, Level};
use crate::{arch, error, info, net};
use alloc::vec::Vec;
use bootinfo::FramebufferInfo;

/// The name is mirrored in `tools/xtask/src/qemu.rs`.
const TEST_NAME_ITEM: &str = "opt/org.marrowos/test";
const LONGEST_TEST_NAME: usize = 64;
/// Ends during boot, so it isn't among the tests below.
const TEST_WITHOUT_ACPI: &str = "no-acpi";
/// On a screen with unused pixels at the end of each row, which no display of QEMU has.
const TEST_WITH_NARROW_SCREEN: &str = "desktop-stride";
/// These run what the released system runs, and the host judges it, so they aren't among the tests
/// below. The disk of this image also has the test programs.
const TESTS_OF_SYSTEM: [&str; 2] = [TEST_WITH_NARROW_SCREEN, "desktop-hostile"];
/// Mirrored in `tools/xtask/src/cases/desktop.rs`.
const UNUSED_PIXELS: u32 = 88;

struct GuestTest {
    name: &'static str,
    body: Body,
}

enum Body {
    /// Gets its own name and ends in a panic report. Returning is a failure.
    Fault(fn(&str)),
    /// Returns true if everything held. Otherwise it has logged the reason as an error.
    Check(fn() -> bool),
}

const TESTS: &[GuestTest] = &[
    GuestTest { name: "cpu-tables", body: Body::Check(checks::cpu_tables) },
    GuestTest { name: "exception-stacks", body: Body::Check(checks::exception_stacks) },
    GuestTest { name: "lower-half", body: Body::Check(checks::lower_half) },
    GuestTest { name: "memory-stress", body: Body::Check(checks::memory_stress) },
    GuestTest { name: "timer-rate", body: Body::Check(time::timer_rate) },
    GuestTest { name: "interrupts", body: Body::Check(interrupts::interrupts) },
    GuestTest { name: "fpu-use", body: Body::Fault(interrupts::use_fpu) },
    GuestTest { name: "page-fault", body: Body::Fault(faults::read_unmapped_page) },
    GuestTest { name: "text-write", body: Body::Fault(faults::write_to_text) },
    GuestTest { name: "text-alias-write", body: Body::Fault(faults::write_to_text_alias) },
    GuestTest { name: "nx-execute", body: Body::Fault(faults::execute_data) },
    GuestTest { name: "stack-overflow", body: Body::Fault(faults::overflow_stack) },
    GuestTest { name: "panic-without-stack", body: Body::Fault(faults::panic_without_stack) },
    GuestTest { name: "double-fault", body: Body::Fault(faults::fault_without_handler) },
    GuestTest { name: "nmi", body: Body::Fault(faults::raise_nmi) },
    GuestTest { name: "host-nmi", body: Body::Fault(faults::wait_for_nmi) },
    GuestTest { name: "panic-locked", body: Body::Fault(faults::panic_with_locked_outputs) },
    GuestTest { name: "preemption", body: Body::Check(threads::preemption) },
    GuestTest { name: "deferred-switch", body: Body::Check(threads::deferred_switch) },
    GuestTest { name: "register-preservation", body: Body::Check(threads::register_preservation) },
    GuestTest { name: "sleep", body: Body::Check(threads::sleep) },
    GuestTest { name: "wait-queue", body: Body::Check(threads_waiting::wait_queue) },
    GuestTest { name: "timed-wait", body: Body::Check(threads_waiting::timed_wait) },
    GuestTest { name: "thread-churn", body: Body::Check(threads_load::thread_churn) },
    GuestTest { name: "concurrency", body: Body::Check(threads_load::concurrency) },
    GuestTest { name: "thread-stack-overflow", body: Body::Fault(faults::overflow_thread_stack) },
    GuestTest { name: "thread-panic", body: Body::Fault(faults::panic_in_thread) },
    GuestTest { name: "user-exit", body: Body::Check(user::exit) },
    GuestTest { name: "user-pointers", body: Body::Check(user_access::pointers) },
    GuestTest { name: "user-isolation", body: Body::Check(user_access::isolation) },
    GuestTest { name: "user-entry", body: Body::Check(user::calls) },
    GuestTest { name: "user-preemption", body: Body::Check(user::preemption) },
    GuestTest { name: "user-registers", body: Body::Check(user::registers) },
    GuestTest { name: "user-elf", body: Body::Check(user_images::hostile_images) },
    GuestTest { name: "user-leaks", body: Body::Check(user_images::leaks) },
    GuestTest { name: "user-storm", body: Body::Check(user::storm) },
    GuestTest { name: "user-limits", body: Body::Check(user::limits) },
    GuestTest { name: "user-fuzz", body: Body::Check(user::fuzz) },
    GuestTest { name: "user-nmi", body: Body::Fault(user::wait_for_nmi) },
    GuestTest { name: "user-copy-race", body: Body::Check(process::user_copy_race) },
    GuestTest { name: "overlapping-faults", body: Body::Check(process::overlapping_faults) },
    GuestTest { name: "shared-kernel-half", body: Body::Check(process::shared_kernel_half) },
    GuestTest { name: "kernel-entry", body: Body::Check(process::kernel_entry) },
    GuestTest { name: "process-start", body: Body::Check(processes::start) },
    GuestTest { name: "process-pipes", body: Body::Check(processes::pipes) },
    GuestTest { name: "process-terminate", body: Body::Check(processes::terminate) },
    GuestTest { name: "process-leaks", body: Body::Check(processes::leaks) },
    GuestTest { name: "process-init", body: Body::Check(processes::init) },
    GuestTest { name: "process-calls", body: Body::Check(processes::calls) },
    GuestTest { name: "process-terminal", body: Body::Check(processes::terminal) },
    GuestTest { name: "process-share", body: Body::Check(processes::share) },
    GuestTest { name: "desktop-calls", body: Body::Check(processes::desktop_calls) },
    GuestTest { name: "desktop-leaks", body: Body::Check(processes::desktop_leaks) },
    GuestTest { name: "permissions", body: Body::Check(processes::permissions) },
    GuestTest { name: "net-calls", body: Body::Check(processes::network_calls) },
    GuestTest { name: "net-leaks", body: Body::Check(processes::network_leaks) },
    GuestTest { name: "net-idle", body: Body::Check(processes::network_idle) },
    GuestTest { name: "files-write", body: Body::Check(files::write) },
    GuestTest { name: "files-check", body: Body::Check(files::check) },
    GuestTest { name: "files-rounds", body: Body::Check(files::write_rounds) },
    GuestTest { name: "files-rounds-check", body: Body::Check(files::check_rounds) },
    GuestTest { name: "files-first-version", body: Body::Check(files::first_version) },
    GuestTest { name: "files-calls", body: Body::Check(files::calls) },
    GuestTest { name: "files-full", body: Body::Check(files::fill) },
    GuestTest { name: "files-errors", body: Body::Check(files::errors) },
    GuestTest { name: "files-read-only", body: Body::Check(files::read_only) },
    GuestTest { name: "files-silence", body: Body::Check(files::silence) },
    GuestTest { name: "files-damage", body: Body::Check(files::damage) },
    GuestTest { name: "files-load", body: Body::Check(files::load) },
    GuestTest { name: "files-fuzz", body: Body::Check(files::random_calls) },
    GuestTest { name: "files-fuzz-user", body: Body::Check(files::random_calls_of_a_user) },
    GuestTest { name: "files-leaks", body: Body::Check(files::leaks) },
    GuestTest { name: "pci", body: Body::Check(drivers::pci) },
    GuestTest { name: "storage-write", body: Body::Check(storage::write_disks) },
    GuestTest { name: "storage-check", body: Body::Check(storage::check_disks) },
    GuestTest { name: "storage-write-high", body: Body::Check(storage::write_disks_high) },
    GuestTest { name: "storage-check-high", body: Body::Check(storage::check_disks_high) },
    GuestTest { name: "storage-load", body: Body::Check(storage::load) },
    GuestTest { name: "storage-errors", body: Body::Check(storage::errors) },
    GuestTest { name: "storage-silence", body: Body::Check(storage::silence) },
    GuestTest { name: "keys", body: Body::Check(input::keys) },
    GuestTest { name: "keys-high", body: Body::Check(input::keys_high) },
    GuestTest { name: "keys-under-load", body: Body::Check(input::keys_under_load) },
    GuestTest { name: "network", body: Body::Check(network::network) },
    GuestTest { name: "network-under-load", body: Body::Check(network::network_under_load) },
    GuestTest {
        name: "network-under-load-high",
        body: Body::Check(network::network_under_load_high),
    },
];

/// True if the boot must act as if the firmware had no ACPI tables.
pub fn hides_acpi() -> bool {
    is_selected(TEST_WITHOUT_ACPI)
}

pub fn has_narrow_screen() -> bool {
    is_selected(TEST_WITH_NARROW_SCREEN)
}

/// Leaves out the last pixels of each row, which stay part of the stride.
pub fn narrow(mut screen: FramebufferInfo) -> FramebufferInfo {
    screen.width = screen.width.saturating_sub(UNUSED_PIXELS);
    screen
}

pub fn runs_system() -> bool {
    TESTS_OF_SYSTEM.into_iter().any(is_selected)
}

fn is_selected(test: &str) -> bool {
    let mut buffer = [0; LONGEST_TEST_NAME];
    fw_cfg::read_text(&FwCfgPorts, TEST_NAME_ITEM, &mut buffer) == Ok(test)
}

/// Must be called before the drivers allocate memory.
pub fn prepare_memory() {
    let mut buffer = [0; LONGEST_TEST_NAME];
    let name = fw_cfg::read_text(&FwCfgPorts, TEST_NAME_ITEM, &mut buffer);
    if name.is_ok_and(|name| drivers::TESTS_WITH_HIGH_BUFFERS.contains(&name)) {
        drivers::use_up_low_memory();
    }
}

/// Runs the test named by the host and stops the CPU.
pub fn run() -> ! {
    // The tests of the drivers use the cards themselves.
    net::start(Vec::new());
    let mut buffer = [0; LONGEST_TEST_NAME];
    match fw_cfg::read_text(&FwCfgPorts, TEST_NAME_ITEM, &mut buffer) {
        Ok(name) => match TESTS.iter().find(|test| test.name == name) {
            Some(test) => run_test(test),
            None => error!("unknown guest test {name:?}"),
        },
        Err(error) => error!("no guest test selected: {error}"),
    }
    arch::halt_forever()
}

fn run_test(GuestTest { name, body }: &GuestTest) {
    match body {
        Body::Fault(trigger) => {
            trigger(name);
            error!("{name}: no fault");
        }
        Body::Check(check) => {
            if check() {
                info!("test passed: {name}");
            }
        }
    }
}

/// Logs the address that a fault test is about to use, so that the host can compare it with the
/// report.
pub fn announce(name: &str, target: u64) {
    log::write(Level::Test, format_args!("{name}: target {target:#018x}"));
}

struct FwCfgPorts;

impl FwCfgPorts {
    const SELECTOR: u16 = 0x510;
    const DATA: u16 = 0x511;
}

impl fw_cfg::Registers for FwCfgPorts {
    fn select(&self, item: u16) {
        // SAFETY: only this type uses the device, and selecting an item doesn't access memory.
        unsafe { arch::write_port_u16(Self::SELECTOR, item) }
    }

    fn read(&self) -> u8 {
        // SAFETY: as for `select`.
        unsafe { arch::read_port(Self::DATA) }
    }
}
