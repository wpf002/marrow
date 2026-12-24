# Status

Last updated: 2026-12-24

## Done

- Repository scaffold, bootstrap script and design documents

## In progress

- M1: boot, serial logging, framebuffer text

## Blocked

- M11 needs an x86_64 UEFI laptop and a USB drive. Nothing before M11 depends on it.

## Not started

- M2 to M10

## Decisions

| Date | Decision | Reason |
|---|---|---|
| 2026-12-24 | Stable Rust 1.95.0, pinned | Naked functions are stable, so exception entry doesn't need nightly's `abi_x86_interrupt` |
| 2026-12-24 | Own UEFI loader using the `uefi` crate | The loader sets up W^X mappings and guard pages before the kernel starts |
| 2026-12-24 | One CPU, other cores parked | Every listed feature works on one core. SMP would add locking and TLB shootdown work to every milestone |
| 2026-12-24 | Monolithic kernel | Fewer IPC paths to build and test before drivers work |
| 2026-12-24 | QEMU runs under TCG | The host is arm64, so x86_64 guests have no hardware acceleration. Test time limits allow for this |
| 2026-12-24 | Work lands on `m<N>/<item>` branches, then fast-forwards to `main` after review | Keeps `main` buildable |
