# Roadmap

Each milestone closes when its automated QEMU test and every earlier test pass on `main`.

| Milestone | Scope | Closing test |
|---|---|---|
| M1 | Kernel entry point, serial logging, framebuffer text | Boot log arrives on serial, and a screen capture contains the expected glyphs |
| M2 | GDT, IDT, exception handlers, frame allocator, paging, heap | Allocator stress passes; page fault, W^X violation and stack overflow are each caught and reported |
| M3 | APIC timer, preemptive scheduler, kernel threads | Threads that never yield all make progress |
| M4 | User mode, syscalls, ELF loader, process isolation | A user program runs; bad pointers are rejected; a process touching kernel or foreign memory is killed and the kernel continues |
| M5 | PS/2 and USB HID keyboard, NVMe, AHCI, virtio-net, one physical NIC | Injected keys arrive from both keyboards; both disks pass write and read-back; both NICs exchange frames |
| M6 | VFS and an on-disk filesystem | Files survive a reboot, and a mount after power loss mid-write is consistent |
| M7 | Init, shell, core utilities, userland runtime | A scripted shell session gives the expected output |
| M8 | ARP, IPv4, ICMP, UDP, TCP, DHCP, DNS | The guest gets a lease, resolves a name and completes a TCP transfer |
| M9 | Compositor, window manager, mouse, login, terminal, file browser | Injected input logs in, opens both apps and moves a window, checked by screen capture |
| M10 | Installer: partition, copy, make bootable | Install to a blank disk, then boot from that disk alone |
| M11 | USB boot on physical hardware | Boot on a laptop and publish `docs/HARDWARE.md` |

## Definition of done

`make iso` produces an image that boots in QEMU and on a laptop, reaches a login screen, opens windows, reads and writes files that persist across reboot, gets a network address, and can install itself to disk.

M11 needs a person with an x86_64 UEFI laptop and a USB drive. The development host is Apple Silicon and can't boot the image natively.
