# Status

Last updated: 2026-12-24

## Done

- Repository scaffold, bootstrap script and design documents
- M1: UEFI loader, kernel entry, serial log, framebuffer console, disk image builder, QEMU test runner
- M2: GDT, TSS, IDT and exception reports, frame allocator, the kernel's own page tables, CPU protections, heap, guarded kernel stacks, guest tests with expected faults
- M3: interrupt handling, local APIC timer, calibrated clock, locks safe against interrupts and preemption, kernel threads, preemptive scheduler, sleep and wait queues
- M4: user mode, system calls, ELF loader shared with the boot loader, process isolation, checked access to user memory, FPU state per process, a minimal runtime and test programs in `user/`

## In progress

- Nothing. M5 is next.

## Blocked

- M11 needs an x86_64 UEFI laptop and a USB drive. Nothing before M11 depends on it.

## Not started

- M5 to M10

## Known issues

| Issue | Fix by |
|---|---|
| CPUs with the Meltdown flaw let a program read kernel memory, because the kernel is mapped in every address space. There are no other mitigations for speculative execution either | Not planned. Later CPUs don't have this flaw |
| On a CPU without UMIP a program can read the addresses of the kernel's descriptor tables with `sgdt` and `sidt` | Not planned. The addresses are fixed anyway |
| A process with many children can fill the process table, so that others can't start any. The kernel goes on | M7, if `init` needs a reserve |
| A program that logs gets more than its share of the CPU, because the kernel can't be preempted while it writes a line. Beside one, a computing program got 28% instead of 50% in QEMU, with gaps of up to 18 ms | M7, when programs write to a terminal |
| One process has one thread, and none can end another | M7 |
| The loader's page tables stay marked as loader memory and are never reused | Not planned. They take well under 1 MiB |
| Page tables that become empty when a stack is unmapped are kept for the next one | Not planned. Their number is bounded by the stack range |
| Heap allocation time grows with the number of free blocks, and the heap never shrinks | M9, if the measured load needs it |
| The `panic-without-stack` case can't tell which fault came first, because that one has no output. It checks only the second | Not planned |
| A machine whose firmware leaves the local APIC in x2APIC mode stops with an error | M11 |
| A machine without the ACPI power management timer stops with an error, because the clock has no other reference | M11 |
| `task::exit` runs no destructors, so memory owned by values on the thread's stack is lost | Not planned. Returning from the entry function drops them |
| `make run` discards guest disk writes | M6 |
| `crates/diskimage` handles 512-byte sectors only | M10 |

Unverified:

- The time stamp counter keeping a constant rate on real CPUs. The kernel doesn't check for that feature, which emulated CPUs lack.
- A boot on firmware without a MADT. OVMF needs ACPI itself, so the QEMU case hides the root pointer from the kernel, and unit tests cover missing and broken tables.
- User mode on a real CPU. Two protections cover behaviour that QEMU doesn't have and have no test aimed at them: ending a program that is interrupted at a return address that isn't canonical, and clearing the x87 instruction pointers before a restore.
- Three details that no test covers. Without them, the cases for user mode that were tried still pass: clearing the direction flag at an exception or interrupt, joining the threads of ended children when their parent ends, and keeping interrupts on while a program is loaded.
- Delivery of a machine check. Only its stack is checked.
- A wait queue woken directly by an interrupt handler.
- A panic while the scheduler's lock is held has no automated case. It was run by hand once from a thread and once from a tick, and both reports were complete.
- `bootstrap.sh` upgrading a real old QEMU. Only its version check was run.
- Nothing has run on physical hardware. That includes the PIC delays and a CPU without SMEP, SMAP or UMIP, which was only emulated.
- A framebuffer above 4 GiB, and RGB pixel order or padded stride in a real boot.
- A panic in the middle of drawing to the screen. The test covers a panic while the log lock is held.
- A third fault, during the report of a second. It should halt without output.
- The error paths of `memory::init` in a boot. The checks on the memory map are unit tested.

## Decisions

| Date | Decision | Reason |
|---|---|---|
| 2026-12-24 | Stable Rust 1.95.0, pinned | Naked functions are stable, so exception entry doesn't need nightly's `abi_x86_interrupt` |
| 2026-12-24 | Own UEFI loader using the `uefi` crate | The loader sets up W^X mappings and guard pages before the kernel starts |
| 2026-12-24 | One CPU, other cores parked | Every listed feature works on one core. SMP would add locking and TLB shootdown work to every milestone |
| 2026-12-24 | Monolithic kernel | Fewer IPC paths to build and test before drivers work |
| 2026-12-24 | QEMU runs under TCG | The host is arm64, so x86_64 guests have no hardware acceleration. Test time limits allow for this |
| 2026-12-24 | Work lands on `m<N>/<item>` branches, then fast-forwards to `main` after review | Keeps `main` buildable |
| 2026-12-24 | Guest tests exist only in a kernel built with the `guest-tests` feature, and QEMU's fw_cfg names the one to run | The released kernel has no code that could trigger a fault, so nothing can select one by accident. `make test` checks that it lacks the fw_cfg name |
| 2026-12-24 | A fault case accepts one exact exception, error code and address, and any other failure line fails it | Ignoring `[panic]` lines would hide a different fault, or a fault that didn't happen |
| 2026-12-24 | Frames with kernel text or rodata stay in the direct map, read-only | All RAM keeps one address, and a write through the alias is reported as a protection fault |
| 2026-12-24 | ACPI memory is read-only in the direct map, and reserved memory isn't mapped | The kernel only parses the tables. Reserved ranges can be device memory |
| 2026-12-24 | Frames below 1 MiB are never handed out | Firmware on real machines is known to write there |
| 2026-12-24 | Frame bitmap instead of a buddy allocator | Drivers need contiguous runs only at setup, so the simpler structure is enough |
| 2026-12-24 | First-fit heap over an address-sorted free list | Neighbouring blocks merge without extra metadata |
| 2026-12-24 | Page faults run on their own stack, besides double faults and NMI | A stack overflow is then reported as the page fault it is, with the address |
| 2026-12-24 | `xtask test` runs QEMU under a supervisor process, and `xtask run` replaces itself with QEMU | SIGKILL can't be caught, so another process has to notice that `xtask` is gone |
| 2026-12-24 | `acpi` 5.2.0 without default features | Version 6 needs a nightly compiler |
| 2026-12-24 | The clock uses the time stamp counter, calibrated against the ACPI power management timer | Counted ticks run late when interrupts are masked. The reference has a fixed frequency and is easy to read |
| 2026-12-24 | xAPIC mode through mapped registers | Every x86_64 CPU so far has it, and firmware normally leaves it active |
| 2026-12-24 | 100 ticks a second, one tick per slice | Short enough for interactive use, and rare enough for emulation. On an overloaded test host ticks still merge, so `timer-rate` looks for one 200 ms window without a pause |
| 2026-12-24 | No FPU state in the kernel, enforced with `CR0.TS` in kernel threads | The kernel target compiles without floating point, so saving it would cost time for nothing |
| 2026-12-24 | `SpinLock` masks interrupts, and the log only disables preemption | Masked sections stay short, while a log line can take milliseconds |
| 2026-12-24 | A lock that is already held panics instead of waiting | On one CPU the wait would never end |
| 2026-12-24 | Threads live in a fixed table, and the entry closure on the new stack | The scheduler never allocates, so it can run in an interrupt |
| 2026-12-24 | `xtask test` runs up to four cases at once and timed ones alone | The suite stays fast without distorting time measurements |
| 2026-12-24 | Entry by `SYSCALL`, return by `iretq` | `SYSRET` can fault in ring 0 on a return address that a program chose. One way back serves calls, interrupts and exceptions |
| 2026-12-24 | No `swapgs` | With one CPU a static holds the kernel stack, so there is no balance to lose. SMP would need it |
| 2026-12-24 | Programs may use x87 and SSE2, not AVX, and their state is switched eagerly | `FXSAVE` works on every x86_64 CPU. A lazy switch leaves the registers of another process in the CPU, where speculative execution can read them |
| 2026-12-24 | Programs are embedded in the kernel image until M6, and the released kernel has only `hello` | It needs no format or loader change that a filesystem would replace. Running `hello` at boot shows that user mode works in the released image |
| 2026-12-24 | The tables below the upper root entries are allocated at boot, for 512 KiB at most | Address spaces never need an update when the kernel maps something |
| 2026-12-24 | The kernel chooses the addresses that `Map` returns, in a window of 64 MiB | It bounds the page tables that a process can use |
| 2026-12-24 | The kernel allocates nothing on its heap for a process, and gives them no memory from the last 1024 free frames. Their kernel stacks may use about 512 of those | A failed heap allocation stops the kernel, so no program may cause one |
| 2026-12-24 | `Log` takes one line of printable ASCII, and the console indents what doesn't fit in a row | A program can't forge kernel lines, as lines of the serial log, which the tests judge, or on the screen. A serial terminal that wraps lines can still show such text at the start of a row |
| 2026-12-24 | User access is checked in the page tables and faults in the copy are caught as well | The check gives errors without a fault, and the second step holds if the mapping changes after it |
