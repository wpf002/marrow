//! Programs that reach for memory and instructions that aren't theirs.

use super::user::{Resources, run};
use crate::arch::{self, mmu};
use crate::error;
use crate::memory;
use abi::ExitStatus;
use alloc::boxed::Box;
use bootinfo::layout;
use core::hint::black_box;
use core::ptr;
use usertests::{Access, PLANTED_NAME, Violation, guard};

const SUCCESS: ExitStatus = ExitStatus::Exited(0);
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

pub fn isolation() -> bool {
    const CR4_UMIP: u64 = 1 << 11;
    const NON_CANONICAL: [u64; 2] = [1 << 47, 0xffff_7fff_ffff_fff0];
    let guard_with =
        |access, address| run("guard", Violation::Memory(access, address).to_argument(), SUCCESS);
    let all_accesses = |address| Access::ALL.into_iter().all(|access| guard_with(access, address));
    let kinds =
        if mmu::read_cr4() & CR4_UMIP != 0 { guard::ALL_KINDS_WITH_UMIP } else { guard::ALL_KINDS };
    // The kernel must have dropped every trace of a program once its parent has ended.
    if !run("guard", kinds, SUCCESS) {
        return false;
    }
    let before = Resources::now();
    for_every_range("user-isolation", all_accesses)
        && all_accesses(0)
        && all_accesses(abi::layout::USER_END)
        && NON_CANONICAL.into_iter().all(all_accesses)
        && before.are_back("violations")
}
