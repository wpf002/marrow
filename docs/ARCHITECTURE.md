# Architecture

This describes the intended design. [STATUS.md](STATUS.md) says which parts exist.

## Boot

1. UEFI firmware starts `\EFI\BOOT\BOOTX64.EFI`, built from `boot/` for `x86_64-unknown-uefi`.
2. The loader reads `\marrow\kernel.elf` from the partition it was started from and validates the ELF headers.
3. It selects a GOP framebuffer mode and records the framebuffer address, stride and pixel format.
4. It builds new page tables, exits boot services, collects the final memory map, loads CR3 and jumps to the kernel.
5. The kernel receives a pointer to `BootInfo`, a `#[repr(C)]` struct defined in `crates/bootinfo`. A magic value and version are checked before any other field is read.
6. The kernel loads its own GDT, TSS and IDT, then its own page tables. The loader's tables also cover holes and device memory, so they serve only until then.
7. It finds the local APIC through ACPI, calibrates its timer and the clock, and starts the scheduler. The boot code goes on as the thread `main`. If any of this fails, the kernel logs the reason and stops.

## Virtual memory

| Range | Use | Flags |
|---|---|---|
| `0x0000_0000_0000_0000` to `0x0000_7fff_ffff_ffff` | User space, one address space per process | Per segment, never W+X |
| `0xffff_8000_0000_0000` upward | Direct map of RAM. Holes, reserved and device memory are left out | RW, NX. Read-only for ACPI memory and for frames with kernel text or rodata |
| `0xffff_c000_0000_0000` upward | Kernel heap, grown on demand | RW, NX |
| `0xffff_d000_0000_0000` upward | Kernel stacks in slots of 64 pages. The lowest page of a slot is the unmapped guard page. The boot stack has slot 0 | RW, NX |
| `0xffff_e000_0000_0000` upward | Device MMIO: the framebuffer, then device registers, each range behind an unmapped page | RW, NX, uncached |
| `0xffff_ffff_8000_0000` upward | Kernel image | Text RX, rodata R, data RW+NX |

- Page 0 is never mapped.
- `EFER.NXE` and `CR0.WP` are always on. SMEP, SMAP and UMIP are enabled when CPUID reports them.
- Kernel mappings live in the upper half of every address space without the user bit.

## Kernel

A monolithic kernel. Drivers run in ring 0. It uses one CPU; other cores stay parked.

| Module | Responsibility |
|---|---|
| `arch` | GDT, TSS, IDT, exception and interrupt entry, context switch, local APIC, port I/O, CPU features |
| `interrupts` | What each interrupt vector does |
| `sync` | Locks that are safe against interrupts and preemption |
| `memory` | Physical frame allocator, page tables, heap |
| `time` | Calibration, clock, timer ticks |
| `task` | Threads, preemptive scheduler, wait queues |
| `process` | Address spaces, ELF loading, handles |
| `syscall` | Entry path, argument validation, dispatch |
| `drivers` | PCI, storage, network, input, framebuffer |
| `fs` | VFS and MarrowFS |
| `net` | ARP, IPv4, ICMP, UDP, TCP, DHCP, DNS |

Dependencies run downward: `syscall` uses `process`, `fs` and `net`; those use `task`, `memory` and `drivers`; `arch` depends on none of them. The exceptions are the two entry paths, which call `log` to report an exception and `interrupts` to handle an interrupt, and `arch::request_reschedule`, which raises a vector that `interrupts` defines.

### Interrupts

Double fault, NMI and page fault handlers run on separate IST stacks, so a kernel stack overflow hits its guard page and is reported. These stacks start in the kernel image, because exceptions are handled before memory can be allocated, and move to guarded stacks once it can.

An exception report gives the vector, error code, CR2, CR3 and all registers. Panics use the same path: serial first, then the screen, then the line `[panic] halted` on serial. It waits for no lock. If the interrupted code held the log lock, the report clears the screen and uses a console of its own. A fault during a report, such as a panic with no stack left for formatting, is reported on serial only and ends with `[panic] halted while reporting`.

After a complete report nothing more is written, even if an NMI wakes the halted CPU.

The legacy PIC is remapped and masked. The local APIC is used through its registers in memory, at the address that the MADT gives. All 256 vectors have a gate:

| Vector | Use | End of interrupt |
|---|---|---|
| 0 to 31 | CPU exceptions and NMI. Fatal | None |
| `0xe0` | Timer | Before the scheduler runs, which may switch threads |
| `0xe1` | Raised by `int` to give up the CPU | None |
| `0xff` | Spurious | None |
| Others | Counted and ignored. The firmware may have left one pending | Only if the APIC has the vector in service |

Handlers run on the stack of the interrupted thread with interrupts masked, and never log.

### Time

The time stamp counter and the APIC timer are both measured at boot against the ACPI power management timer. Two windows of 50 ms in a row must agree, and every wait is bounded, so a missing or stuck reference gives an error. `time::now()` is computed from the time stamp counter. It doesn't depend on ticks, because ticks merge while interrupts are masked or a host doesn't run the virtual CPU.

### Threads

- The scheduler is preemptive round robin. The timer ticks 100 times a second, and each tick ends the slice of the running thread. An idle thread halts the CPU when nothing else can run.
- A thread has a guarded stack of 8 pages and an entry in a fixed table of 1024, one for each stack slot. Starting one takes nothing from the heap. The next thread to run frees the stack of a finished one, before `join` returns.
- `task::exit` runs no destructors, so memory owned by values on the stack is lost. Returning from the entry function drops everything.
- A switch saves `rbx`, `rbp`, `r12` to `r15` and the stack pointer. The interrupt entry saves all general registers, which covers the rest when a thread is preempted.
- The kernel is compiled without floating point, so neither saves FPU or SSE state. `CR0.TS` stays set, which turns any such instruction into exception 7. User programs will need their state saved from M4 on.
- `task::sleep` wakes at the first tick at or after its deadline. `WaitQueue::wait_until` checks its condition and queues the thread with interrupts masked, so no wakeup is lost.

### Locks

`SpinLock` masks interrupts while it is held. The log's outputs use `ThreadLock`, which only disables preemption, because a line takes milliseconds on a real UART. A tick that arrives meanwhile takes effect when the lock is released. With one CPU nobody ever waits for a lock: taking one that is already held panics, and so does giving up the CPU while holding one. `kernel/src/sync/mod.rs` gives the lock order.

### System calls

User code enters through `SYSCALL`. The number is in `rax`, arguments in `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9`, and the result in `rax`. Negative results are error codes.

Every user pointer and length is checked for overflow, for lying in the user range, and for mapped pages with the needed permission. Data is copied through one pair of functions, `copy_from_user` and `copy_to_user`. No other code dereferences a user address.

### Storage

MarrowFS is a block filesystem with 4 KiB blocks, a superblock, allocation bitmaps, inodes with extents, and a metadata journal replayed at mount. Disks use GPT.

## Userland

Programs are static ELF files linked against a small runtime in `user/`. PID 1 is `init`, which starts the login screen, or a shell on the serial console in tests.

The compositor is a user process that owns the framebuffer. Clients draw into shared-memory surfaces and exchange events with it over IPC channels.

## Testing

A host tool, `tools/xtask`, boots a fresh copy of the disk image in headless QEMU with a time limit. It waits for a completion line on the serial log, captures the screen over QMP, and decodes the text by matching glyph cells. A test passes only if the expected serial and screen lines are present. A timeout, an early exit, or an error or panic line from the loader or kernel is a failure.

Tests that run inside the kernel are compiled only with the `guest-tests` feature, into a second kernel and disk image. The host names the test to run through QEMU's fw_cfg item `opt/org.marrowos/test`. The released image has none of this code.

A case can expect a fault. The guest first logs the address it is about to use. The case passes only if the first failure line is that exception with the expected error code and address, the report is complete, and the screen shows it too. No fault, another fault, a second one or any error line is a failure.

Every fault case gets an NMI from the host after the report, which must change nothing. Up to four cases run at once. Those that measure time run alone afterwards, with tolerances for a host that stops the virtual CPU.

A supervisor process owns each headless QEMU and stops it when `xtask` ends, also by SIGKILL. QEMU stops by itself if the supervisor is killed.

Logic that doesn't touch hardware builds on the host, in `no_std` crates or in the kernel crate itself, and is unit tested there. `crates/paging`, which builds page tables, is shared by the loader and the kernel.

## Third-party crates

| Crate | Used by | Purpose |
|---|---|---|
| `uefi` | `boot/` | UEFI protocol bindings |
| `acpi` | `kernel/` | ACPI table parsing |

No others are allowed, in host tools as well.
