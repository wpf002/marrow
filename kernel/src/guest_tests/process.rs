//! Tests of what only the kernel can see of processes.

use crate::arch::exception::PAGE_FAULT;
use crate::arch::mmu;
use crate::memory::stack::KernelStack;
use crate::memory::user_buffer::{UserBuffer, copy_from_user, copy_to_user};
use crate::memory::user_space::UserSpace;
use crate::memory::{self, global_heap};
use crate::{arch, error, process, task};
use abi::layout::PAGE_SIZE;
use abi::{Error, ExitStatus};
use alloc::vec;
use alloc::vec::Vec;
use bootinfo::layout::KERNEL_HEAP_BASE;
use core::arch::asm;
use core::hint::spin_loop;
use core::ptr::with_exposed_provenance;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const ALIGNMENT_CHECK_FLAG: u64 = 1 << 18;
const TASK_SWITCHED: u64 = 1 << 3;
/// Names no process. The threads here only borrow an address space.
const NO_PROCESS: u64 = 0;

/// Runs `action` in a thread that has a user address space, as a system call would. Returns its
/// result, or false if the thread can't be set up.
fn in_user_space(action: fn(&mut UserSpace) -> bool) -> bool {
    static RESULT: AtomicBool = AtomicBool::new(false);
    RESULT.store(false, Ordering::Relaxed);
    let thread = task::spawn("borrower", move || {
        let mut space = UserSpace::new().expect("there is memory for one more root table");
        // SAFETY: the address space lives until after the thread is detached.
        unsafe { task::attach_process(NO_PROCESS, space.root()) };
        RESULT.store(action(&mut space), Ordering::Relaxed);
        task::detach_process();
    });
    match thread {
        Ok(thread) => thread.join(),
        Err(error) => error!("{error}"),
    }
    RESULT.load(Ordering::Relaxed)
}

fn holds(what: &str, is_true: bool) -> bool {
    if !is_true {
        error!("{what}: doesn't hold");
    }
    is_true
}

fn flags() -> u64 {
    let flags: u64;
    // SAFETY: this only reads the flags, through a push that is popped again.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    flags
}

/// Takes a page away between the check of a buffer and the copy, in both directions.
pub fn user_copy_race() -> bool {
    // The kernel keeps the page table that the first thread's stack may need.
    in_user_space(|_| true);
    let free_frames = memory::free_frame_count();
    let is_harmless = in_user_space(copy_without_page);
    is_harmless && holds("frames come back", memory::free_frame_count() == free_frames)
}

fn copy_without_page(space: &mut UserSpace) -> bool {
    const LENGTH: usize = 64;
    const OLD: [u8; LENGTH] = [0x11; LENGTH];
    const NEW: [u8; LENGTH] = [0x22; LENGTH];
    let start = space.map(2 * PAGE_SIZE).expect("the window is empty");
    let second_page = start + PAGE_SIZE;
    // Half of the buffer lies in each page.
    let address = second_page - LENGTH as u64 / 2;
    let mut bytes = [0; LENGTH];
    // This also brings both pages into the TLB.
    copy_to_user(address, &OLD).expect("the pages are writable");
    let reading = UserBuffer::readable(address, LENGTH).expect("the pages are readable");
    let writing = UserBuffer::writable(address, LENGTH).expect("the pages are writable");
    space.unmap(second_page, PAGE_SIZE).expect("the page is mapped");

    let write_result = writing.write(&NEW);
    let flags_after_write = flags();
    let read_result = reading.read(&mut bytes);
    let flags_after_read = flags();

    let mut first_half = [0; LENGTH / 2];
    let is_first_page_intact = copy_from_user(address, &mut first_half).is_ok();
    space.map(PAGE_SIZE).expect("the page is free again");
    let mut new_page = [0xff; LENGTH / 2];
    let is_new_page_readable = copy_from_user(second_page, &mut new_page).is_ok();
    let has_whole_buffer_again = copy_to_user(address, &OLD).is_ok();

    let interrupt_flag = 1 << 9;
    [
        ("the write fails", write_result == Err(Error::BadAddress)),
        ("the read fails", read_result == Err(Error::BadAddress)),
        ("the write protects user memory again", flags_after_write & ALIGNMENT_CHECK_FLAG == 0),
        ("the read protects user memory again", flags_after_read & ALIGNMENT_CHECK_FLAG == 0),
        ("interrupts stay enabled", flags_after_write & flags_after_read & interrupt_flag != 0),
        ("the copy stops at the missing page", bytes[LENGTH / 2..] == [0; LENGTH / 2]),
        ("the first page is still there", is_first_page_intact && first_half == NEW[..LENGTH / 2]),
        ("a page that is mapped again is zero", is_new_page_readable && new_page == [0; 32]),
        ("the next copy works", has_whole_buffer_again),
    ]
    .into_iter()
    .fold(true, |all_hold, (what, is_true)| holds(what, is_true) && all_hold)
}

/// Ends processes by page faults while others are still busy with theirs. Freeing their memory takes
/// long enough that the timer interrupts it, and the frames must not share a stack then.
pub fn overlapping_faults() -> bool {
    const PROCESSES: usize = 16;
    const ROUNDS: usize = 4;
    const KILLED: ExitStatus = ExitStatus::Killed { vector: PAGE_FAULT as u8 };
    (0..ROUNDS).all(|_| {
        let children: Vec<_> = (0..PROCESSES)
            .map(|_| process::spawn("limits", usertests::limits::FAULT_WITH_MEMORY))
            .collect();
        children.into_iter().fold(true, |all_hold, child| {
            let status = child.ok().and_then(process::wait);
            holds("each process ends by its own fault", status == Some(KILLED)) && all_hold
        })
    })
}

/// Physical address of the local APIC's registers and the offset of its version.
const APIC: u64 = 0xfee0_0000;
const APIC_VERSION: u64 = 0x30;

static STEP: AtomicU64 = AtomicU64::new(0);
const SPACE_IS_LIVE: u64 = 1;
const MAPPINGS_ARE_NEW: u64 = 2;
static HEAP_ADDRESS: AtomicU64 = AtomicU64::new(0);
static STACK_ADDRESS: AtomicU64 = AtomicU64::new(0);
static DEVICE_ADDRESS: AtomicU64 = AtomicU64::new(0);
const PATTERN: u64 = 0x5a5a_1234_8765_a5a5;

fn wait_for_step(step: u64) {
    while STEP.load(Ordering::Acquire) != step {
        task::yield_now();
    }
}

/// Adds heap, stack and device mappings while a process address space is in use, and checks that it
/// has them too.
pub fn shared_kernel_half() -> bool {
    let mapper = task::spawn("mapper", || {
        wait_for_step(SPACE_IS_LIVE);
        // More than the heap has mapped, so it must grow.
        let words = global_heap::mapped_size() as usize / size_of::<u64>() + 1;
        let heap: Vec<u64> = vec![PATTERN; words];
        let last_word = &raw const heap[words - 1];
        HEAP_ADDRESS.store(last_word.expose_provenance() as u64, Ordering::Relaxed);
        let stack = KernelStack::allocate(1).expect("there is a free stack slot");
        STACK_ADDRESS.store(stack.top() - size_of::<u64>() as u64, Ordering::Relaxed);
        let device = memory::map_device(APIC, PAGE_SIZE).expect("the APIC isn't RAM");
        DEVICE_ADDRESS.store(device + APIC_VERSION, Ordering::Relaxed);
        // Nothing unmaps them before the other thread has looked.
        core::mem::forget((heap, stack));
        STEP.store(MAPPINGS_ARE_NEW, Ordering::Release);
    });
    let mapper = match mapper {
        Ok(mapper) => mapper,
        Err(error) => {
            error!("shared-kernel-half: {error}");
            return false;
        }
    };
    let is_shared = in_user_space(|space| {
        STEP.store(SPACE_IS_LIVE, Ordering::Release);
        wait_for_step(MAPPINGS_ARE_NEW);
        let heap_word = read_kernel_word(&HEAP_ADDRESS);
        // The contents are arbitrary, but reading them would fault without the mapping.
        read_kernel_word(&STACK_ADDRESS);
        let version = read_apic_version();
        holds("the process has the new heap", heap_word == PATTERN)
            & holds("the process has the new device", (0x10..=0x15).contains(&version))
            & holds("the process runs on its own root", mmu::page_table_root() == space.root())
            & holds("the upper halves are equal", has_kernel_half(space.root()))
    });
    mapper.join();
    is_shared
}

fn read_kernel_word(address: &AtomicU64) -> u64 {
    let word = with_exposed_provenance::<u64>(address.load(Ordering::Relaxed) as usize);
    // SAFETY: `shared_kernel_half` mapped this aligned address for good. Nothing writes to it.
    unsafe { word.read_volatile() }
}

/// The APIC only allows accesses of four bytes.
fn read_apic_version() -> u32 {
    const VERSION_MASK: u32 = 0xff;
    let register = with_exposed_provenance::<u32>(DEVICE_ADDRESS.load(Ordering::Relaxed) as usize);
    // SAFETY: `shared_kernel_half` mapped the registers for good, and reading this one has no side
    // effect.
    unsafe { register.read_volatile() & VERSION_MASK }
}

/// Also checks that no entry from the heap on is empty, so that none can be added later.
fn has_kernel_half(root: u64) -> bool {
    const FIRST_UPPER_ENTRY: usize = 256;
    const FIRST_HEAP_ENTRY: usize = (KERNEL_HEAP_BASE >> 39) as usize % 512;
    const USER_BIT: u64 = 1 << 2;
    /// The CPU sets this one in the table that it uses.
    const ACCESSED_BIT: u64 = 1 << 5;
    let entry = |root: u64, index: usize| {
        let table = with_exposed_provenance::<u64>(memory::direct_map_address(root) as usize);
        // SAFETY: both roots are whole frames in RAM that stay allocated meanwhile.
        unsafe { table.add(index).read_volatile() }
    };
    (FIRST_UPPER_ENTRY..512).all(|index| {
        let [own, kernel] =
            [root, memory::kernel_root()].map(|root| entry(root, index) & !ACCESSED_BIT);
        own == kernel && own & USER_BIT == 0 && (own != 0 || index < FIRST_HEAP_ENTRY)
    })
}

/// Checks the CPU state that entries into the kernel and switches between threads must set.
pub fn kernel_entry() -> bool {
    let clears_flag = switch_with_user_access_allowed();
    let has_fpu = in_user_space(|_| {
        let before = mmu::read_cr0() & TASK_SWITCHED;
        // The main thread runs meanwhile, and "observer" below.
        let observer = task::spawn("observer", || {
            OBSERVED.store(mmu::read_cr0() | OBSERVATION_IS_MADE, Ordering::Release);
        });
        let Ok(observer) = observer else { return false };
        observer.join();
        let after = mmu::read_cr0() & TASK_SWITCHED;
        holds("a process may use the FPU", before == 0 && after == 0)
    });
    let observed = OBSERVED.load(Ordering::Acquire);
    clears_flag
        & has_fpu
        & holds("other threads may not use the FPU", observed & TASK_SWITCHED != 0)
        & holds("the main thread may not either", mmu::read_cr0() & TASK_SWITCHED != 0)
}

/// CR0 or the flags as another thread found them, with a bit that marks them as valid.
static OBSERVED: AtomicU64 = AtomicU64::new(0);
const OBSERVATION_IS_MADE: u64 = 1 << 63;

/// Lets the timer interrupt this thread while its alignment check flag is set, as in a copy of user
/// memory. The interrupt entry leads straight to a new thread, which has the flags that it left.
fn switch_with_user_access_allowed() -> bool {
    OBSERVED.store(0, Ordering::Relaxed);
    let observer = task::spawn("observer", || {
        OBSERVED.store(flags() | OBSERVATION_IS_MADE, Ordering::Release);
    });
    let Ok(observer) = observer else { return false };
    // SAFETY: the flag only suspends SMAP. No lock is held, and nothing here has a user address.
    unsafe { asm!("pushfq", "or dword ptr [rsp], {}", "popfq", const ALIGNMENT_CHECK_FLAG as i32) };
    while OBSERVED.load(Ordering::Acquire) == 0 {
        spin_loop();
    }
    let own_flags = flags();
    // SAFETY: this puts the flag back.
    unsafe {
        asm!("pushfq", "and dword ptr [rsp], {}", "popfq", const !(ALIGNMENT_CHECK_FLAG as i32));
    }
    observer.join();
    let observed = OBSERVED.load(Ordering::Acquire);
    holds("an interrupt protects user memory", observed & ALIGNMENT_CHECK_FLAG == 0)
        & holds("the interrupted thread has its flag back", own_flags & ALIGNMENT_CHECK_FLAG != 0)
        & holds("interrupts are enabled", arch::are_interrupts_enabled())
}
