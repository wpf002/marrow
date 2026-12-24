# Status

Last updated: 2026-12-24

## Done

- Repository scaffold, bootstrap script and design documents
- M1: UEFI loader, kernel entry, serial log, framebuffer console, disk image builder, QEMU test runner

## In progress

- Nothing. M2 is next.

## Blocked

- M11 needs an x86_64 UEFI laptop and a USB drive. Nothing before M11 depends on it.

## Not started

- M2 to M10

## Known issues

| Issue | Fix by |
|---|---|
| The direct map gives kernel text and rodata a writable alias | M2, with a test that writes to text through the direct map |
| The direct map covers holes and device memory as write-back, which conflicts with the uncached framebuffer mapping on machines with RAM above it | M2, map RAM regions only |
| The firmware GDT and IDT stay loaded until the kernel replaces them | M2, before any frame is allocated |
| A panic while the log lock is held reaches serial only, so a machine without a UART shows nothing | M2 |
| Killing `xtask` with a signal leaves its QEMU process running | M2 |
| `make run` discards guest disk writes | M6 |
| `crates/diskimage` handles 512-byte sectors only | M10 |

M1 is untested on physical hardware, with a framebuffer above 4 GiB, and with RGB pixel order or padded stride in a real boot.

## Decisions

| Date | Decision | Reason |
|---|---|---|
| 2026-12-24 | Stable Rust 1.95.0, pinned | Naked functions are stable, so exception entry doesn't need nightly's `abi_x86_interrupt` |
| 2026-12-24 | Own UEFI loader using the `uefi` crate | The loader sets up W^X mappings and guard pages before the kernel starts |
| 2026-12-24 | One CPU, other cores parked | Every listed feature works on one core. SMP would add locking and TLB shootdown work to every milestone |
| 2026-12-24 | Monolithic kernel | Fewer IPC paths to build and test before drivers work |
| 2026-12-24 | QEMU runs under TCG | The host is arm64, so x86_64 guests have no hardware acceleration. Test time limits allow for this |
| 2026-12-24 | Work lands on `m<N>/<item>` branches, then fast-forwards to `main` after review | Keeps `main` buildable |
