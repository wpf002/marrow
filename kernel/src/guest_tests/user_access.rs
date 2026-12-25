//! Programs that reach for memory and instructions that aren't theirs.

use super::user::{Resources, run, run_together};
use crate::arch::{self, mmu};
use crate::error;
use crate::memory;
use abi::ExitStatus;
use abi::layout::PAGE_SIZE;
use alloc::boxed::Box;
use alloc::vec::Vec;
use bootinfo::layout;
use core::hint::black_box;
use core::ptr;
use usertests::{Access, Kind, PLANTED_NAME, Violation, guard};

const SUCCESS: ExitStatus = ExitStatus::Exited(0);
const DEBUG: u8 = 1;
const PAGE_FAULT: u8 = 14;
const FILLER: u8 = 0x5a;

/// Kernel memory that a program would find useful.
#[repr(align(64))]
struct Bait([u8; 64]);

impl Bait {
    const fn new() -> Self {
        let mut bytes = [FILLER; 64];
        let name = PLANTED_NAME.as_bytes();
        let mut index = 0;
        while index < name.len() {
            bytes[index] = name[index];
            index += 1;
        }
        Self(bytes)
    }

    fn address(&self) -> u64 {
        self.0.as_ptr() as u64
    }
}

static CONSTANT_BAIT: Bait = Bait::new();
static mut WRITABLE_BAIT: Bait = Bait::new();

/// Calls `check` with a mapped address in every range of the kernel. The bait must be the same
/// afterwards.
fn for_every_range(name: &str, check: impl Fn(u64) -> bool) -> bool {
    let on_heap = Box::new(Bait::new());
    let on_stack = Bait::new();
    let writable = &raw const WRITABLE_BAIT;
    let Some(physical) = memory::translate(on_heap.address()) else {
        error!("{name}: the heap isn't mapped");
        return false;
    };
    let baits = [
        on_heap.address(),
        memory::direct_map_address(physical),
        on_stack.address(),
        CONSTANT_BAIT.address(),
        writable as u64,
    ];
    let others = [
        layout::DIRECT_MAP_BASE + 0x10_0000,
        layout::FRAMEBUFFER_BASE,
        arch::exception_stack_tops().page_fault - 64,
        // The start of the kernel's code.
        layout::KERNEL_IMAGE_BASE,
    ];
    let all_hold = baits.into_iter().all(&check) && others.into_iter().all(check);
    for address in baits {
        // SAFETY: each address is that of a bait. Volatile, since a program may have written there
        // without the compiler knowing.
        let bytes = unsafe { ptr::read_volatile(black_box(address as *const [u8; 64])) };
        if bytes != Bait::new().0 {
            error!("{name}: a program has changed the kernel's memory at {address:#x}");
            return false;
        }
    }
    all_hold
}

pub fn pointers() -> bool {
    run("pointers", 0, SUCCESS)
        && for_every_range("user-pointers", |address| run("pointers", address, SUCCESS))
}

/// The CPU delivers both exceptions on a stack that all processes share, and the kernel blocks while
/// it ends a process. The host compares the addresses, so no frame may replace another.
fn violate_together() -> bool {
    const ROUNDS: u64 = 4;
    const PAIRS: u64 = 20;
    (0..ROUNDS).all(|round| {
        let programs: Vec<_> = (0..PAIRS)
            .flat_map(|pair| {
                let page = (round * PAIRS + pair) * PAGE_SIZE;
                [
                    (Violation::Memory(Access::Read, page), PAGE_FAULT),
                    (Violation::Kind(Kind::DebugTrap), DEBUG),
                ]
            })
            .map(|(violation, vector)| {
                ("violator", violation.to_argument(), ExitStatus::Killed { vector })
            })
            .collect();
        run_together(&programs)
    })
}

pub fn isolation() -> bool {
    const CR4_UMIP: u64 = 1 << 11;
    const NON_CANONICAL: [u64; 2] = [1 << 47, 0xffff_7fff_ffff_fff0];
    let guard_with =
        |access, address| run("guard", Violation::Memory(access, address).to_argument(), SUCCESS);
    let all_accesses = |address| Access::ALL.into_iter().all(|access| guard_with(access, address));
    let kinds =
        if mmu::read_cr4() & CR4_UMIP != 0 { guard::ALL_KINDS_WITH_UMIP } else { guard::ALL_KINDS };
    if !run("guard", kinds, SUCCESS) {
        return false;
    }
    let Some(before) = Resources::after_peak() else { return false };
    for_every_range("user-isolation", all_accesses)
        && all_accesses(0)
        && all_accesses(abi::layout::USER_END)
        && NON_CANONICAL.into_iter().all(all_accesses)
        && violate_together()
        && before.are_back("violations")
}
