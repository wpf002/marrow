# Status

Last updated: 2026-12-24

## Done

- Repository scaffold, bootstrap script and design documents
- M1: UEFI loader, kernel entry, serial log, framebuffer console, disk image builder, QEMU test runner
- M2: GDT, TSS, IDT and exception reports, frame allocator, the kernel's own page tables, CPU protections, heap, guarded kernel stacks, guest tests with expected faults

## In progress

- Nothing. M3 is next.

## Blocked

- M11 needs an x86_64 UEFI laptop and a USB drive. Nothing before M11 depends on it.

## Not started

- M3 to M10

## Known issues

| Issue | Fix by |
|---|---|
| Every exception stops the kernel | M4, which kills the user process that caused it instead |
| The loader's page tables stay marked as loader memory and are never reused | Not planned. They take well under 1 MiB |
| Page tables that become empty when a stack is unmapped are kept for the next one | Not planned. Their number is bounded by the stack range |
| Heap allocation time grows with the number of free blocks, and the heap never shrinks | M9, if the measured load needs it |
| An NMI after a finished report wakes the halted CPU and prints a second report, which wrongly ends in `halted while reporting` | M3 |
| The `panic-without-stack` case can't tell which fault came first, because that one has no output. It checks only the second | Not planned |
| `bootstrap.sh` keeps an installed QEMU older than 10.2, which `make test` can't use. Run `brew upgrade qemu` | M3 |
| `make run` discards guest disk writes | M6 |
| `crates/diskimage` handles 512-byte sectors only | M10 |

Unverified:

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
