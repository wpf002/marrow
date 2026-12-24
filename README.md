# MarrowOS

A prototype x86_64 operating system written in Rust. It boots through UEFI, runs in QEMU, and targets booting on a laptop from USB.

The kernel, drivers, filesystem, network stack, userland and desktop are written from scratch. Third-party crates are used only for UEFI bindings and ACPI table parsing.

Progress is tracked in [docs/STATUS.md](docs/STATUS.md).

## Requirements

- macOS with [Homebrew](https://brew.sh) and [rustup](https://rustup.rs)
- About 2 GB of free disk space

## Setup

```bash
git clone https://github.com/wpf002/marrow.git
cd marrow
./scripts/bootstrap.sh
```

`bootstrap.sh` installs QEMU, mtools, gptfdisk and the pinned Rust toolchain. It never overwrites existing files.

## Commands

| Command | Action |
|---|---|
| `make run` | Boot in QEMU with the serial console on stdio |
| `make clean` | Remove build output |

## Layout

| Path | Contents |
|---|---|
| `boot/` | UEFI loader |
| `kernel/` | Kernel |
| `crates/` | `no_std` libraries shared between components |
| `user/` | Init, shell, utilities and the userland runtime |
| `tools/` | Host-side image builder and QEMU test runner |
| `docs/` | Architecture, roadmap and status |

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [Roadmap](docs/ROADMAP.md)
- [Status](docs/STATUS.md)
