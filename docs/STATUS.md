# Status

Last updated: 2026-12-26

## Done

- Repository scaffold, bootstrap script and design documents
- M1: UEFI loader, kernel entry, serial log, framebuffer console, disk image builder, QEMU test runner
- M2: GDT, TSS, IDT and exception reports, frame allocator, the kernel's own page tables, CPU protections, heap, guarded kernel stacks, guest tests with expected faults
- M3: interrupt handling, local APIC timer, calibrated clock, locks safe against interrupts and preemption, kernel threads, preemptive scheduler, sleep and wait queues
- M4: user mode, system calls, ELF loader shared with the boot loader, process isolation, checked access to user memory, FPU state per process, a minimal runtime and test programs in `user/`
- M5: PCI Express, memory for DMA, MSI and MSI-X, PS/2 and USB keyboards, NVMe and SATA disks, virtio-net and Intel 82574L network cards
- M6: MarrowFS, file system calls with descriptors for each process, a root volume on NVMe and SATA disks that survives reboots and losses of power, `hello` started from its file
- M7: `init`, a shell with pipelines, redirections, variables and scripts, 20 utilities, a runtime with heap, buffered streams, files and processes, and in the kernel pipes, inherited descriptors, a terminal with line editing and Ctrl+C, sessions, and a way to end processes
- M8: ARP, IPv4, ICMP, UDP, TCP, DHCP and DNS, sockets as descriptors, a configuration by DHCP or by hand, the commands `network`, `ping`, `lookup`, `connect` and `serve`, and tests against a virtual host and QEMU's own network

## Blocked

- M11 needs an x86_64 UEFI laptop and a USB drive. Nothing before M11 depends on it.

## Not started

- M9 and M10

## Known issues

| Issue | Fix by |
|---|---|
| CPUs with the Meltdown flaw let a program read kernel memory, because the kernel is mapped in every address space. There are no other mitigations for speculative execution either | Not planned. Later CPUs don't have this flaw |
| On a CPU without UMIP a program can read the addresses of the kernel's descriptor tables with `sgdt` and `sidt` | Not planned. The addresses are fixed anyway |
| One process has one thread | Not planned before a program needs more |
| The loader's page tables stay marked as loader memory and are never reused | Not planned. They take well under 1 MiB |
| Page tables that become empty when a stack is unmapped are kept for the next one | Not planned. Their number is bounded by the stack range |
| The kernel's heap never shrinks, and the time of an allocation grows with the number of free blocks | Not planned. With 12 windows open, and in the tests that open and close connections, an allocation looked at 7 free blocks at most |
| The `panic-without-stack` case can't tell which fault came first, because that one has no output. It checks only the second | Not planned |
| A machine whose firmware leaves the local APIC in x2APIC mode stops with an error | M11 |
| A machine without the ACPI power management timer stops with an error, because the clock has no other reference | M11 |
| `task::exit` runs no destructors, so memory owned by values on the thread's stack is lost | Not planned. Returning from the entry function drops them |
| Keyboards and mice behind a USB hub, a dock or a monitor aren't found, nor devices without the boot protocol, such as tablets and most touchpads | M11. Hubs need split transactions, and the others a parser for report descriptors. Which of them the test laptop has decides what comes first. Built-in keyboards and touchpads mostly also answer as PS/2 |
| The only physical network card with a driver is the Intel 82574L. Laptops mostly have Intel I219, I225 or I226, or Realtek chips, and Wi-Fi. None of those works | M11, for the chip of the test laptop |
| Disks behind Intel RST, VMD or another RAID mode aren't found. The firmware must be set to AHCI or NVMe | M11, in `docs/HARDWARE.md` |
| Disks can't be added while the system runs. A SATA drive that is away for more than a second while a request needs it is given up until the next boot | Not planned |
| NVMe drives that need memory of the host for good speed don't get it. There are no power states and no shutdown notice | M10, with shutting down |
| SATA drives locked with a password are refused | Not planned |
| A mount reads all trees of the volume, so its time grows with the amount of data | Not planned. It reads at most one block for each MiB |
| Finding a name takes time proportional to the size of the directory | Not planned. `/bin`, the largest directory of the image, has about 25 names. M10 can revisit it if the installer or the desktop makes large ones |
| A mount checks the trees but not the contents of directories and files. Damage there shows when they are read | Not planned. The installer and `xtask` can check a whole volume |
| If the commit that runs every 5 seconds is the first to get `WritesLost`, only the log says so. The changes stay in memory and are written again, so a later `Sync` that returns `Ok` is right | Not planned |
| A system started from a USB stick has no root volume, because there is no driver for USB storage | M11 |
| Programs have no environment variables, and the shell has no wildcards, functions or job control | Not planned. The grammar refuses `*`, `(` and backquotes, so they can be added later |
| There is no command to shut down. `sync` and closing the machine is safe | M10, with shutting down |
| If the serial port stops taking data, the kernel waits for up to 100,000 reads of its status with preemption off. That takes about 3 ms in QEMU and may take 100 ms on real hardware. It happens once for each stall | M11 |
| Only the first partition with MarrowFS is tried. If its mount fails, there is no root | M10 |
| An xHCI controller that fails for good isn't started again, so its keyboards stay dead until the next boot | M11, if it happens |
| Only the first network card is used | Not planned before a machine needs two |
| A connection whose other end vanishes without a word stays open while neither side sends, because there is no keep-alive. `SetTimeout` lets a program give up | Not planned |
| TCP has no window scaling, no selective acknowledgements and no timestamps, so a connection moves at most 32 KiB in each round trip | Not planned before a real link needs more |
| No IPv6, no fragments, no DNS over TCP, no multicast | Not planned |
| There is no TLS, so nothing that programs send is secret or signed | Not planned |
| All SATA drives spin up at the same time | Not planned |
| PCI devices whose BARs the firmware left without an address are skipped | M11 |
| `crates/diskimage` handles 512-byte sectors only | M10 |
| A user can fill the disk, because there are no quotas | Not planned before two people share a machine |
| Within one user every program can read, change and end everything else of that user | Not planned. It is the model: a user is the boundary |
| The desktop has one screen size, that of the firmware's mode at the start, and one screen | M11 |
| There is no clipboard, no scroll bar to drag, and no way to change the colours or the keyboard layout | Not planned |
| The viewer of the file browser opens no file larger than 128 KiB, and says so | Not planned |

Unverified:

- Lost writes in QEMU. Killing QEMU doesn't lose writes that the host already accepted, so the cases `files-power-*` only show that a mount works after a stop at any moment. Writes that a disk had accepted but not flushed are dropped and reordered in the host tests of `crates/marrowfs` only.
- MarrowFS on a real disk, and whether real disks keep what they confirmed with a flush.
- Every driver on real hardware. All of them have run in QEMU only.
- What QEMU can't show about disks: taking the controllers over from the firmware, drives that take seconds to spin up, adapters with 32-bit addresses, SATA drives with 4096-byte sectors, a fatal status of an NVMe controller, and a drive that is replaced or loses power while the system runs. The decisions of the driver in the last case are unit tested, and the reset itself runs in `ahci-silence`.
- The reset of a SATA link after silence. The `ahci-silence` case also passes without it, because stopping the port is enough in QEMU.
- What QEMU can't show about USB: controllers with scratchpad pages, USB 3 links that fail, transactions that stall, a command that has to be aborted, a port that loses its devices without sending an event each time, and the port routing of Intel's 7 and 8 series.
- The 82574L negotiating a link, and frames with a wrong checksum. QEMU's card has neither.
- In QEMU, that the pauses of a USB port grow even if the driver wakes up late. The `usb-flapping` case also passes with the code that got this wrong, because QEMU sends an event for every plug change. Only a unit test in `back_off.rs` covers it.
- The network outside of QEMU and the test harness: real switches, routers, DHCP and DNS servers.
- Whether `RDSEED`, `RDRAND` and the jitter of the clock are good sources on real CPUs. QEMU emulates them.
- PS/2 controllers in laptops that answer the self test in an unusual way.
- Disks without message interrupts. The polling itself is covered by the network case `virtio-net-without-interrupts`.
- The time stamp counter keeping a constant rate on real CPUs. The kernel doesn't check for that feature, which emulated CPUs lack.
- A boot on firmware without a MADT. OVMF needs ACPI itself, so the QEMU case hides the root pointer from the kernel, and unit tests cover missing and broken tables.
- User mode on a real CPU. Two protections cover behaviour that QEMU doesn't have and have no test aimed at them: ending a program that is interrupted at a return address that isn't canonical, and clearing the x87 instruction pointers before a restore.
- Three details that no test covers. Without them, the cases for user mode that were tried still pass: clearing the direction flag at an exception or interrupt, joining the threads of ended children when their parent ends, and keeping interrupts on while a program is loaded.
- Delivery of a machine check. Only its stack is checked.
- A wait queue woken directly by an interrupt handler.
- A panic while the scheduler's lock is held has no automated case. It was run by hand once from a thread and once from a tick, and both reports were complete.
- `bootstrap.sh` upgrading a real old QEMU. Only its version check was run.
- Nothing has run on physical hardware. That includes the PIC delays and a CPU without SMEP, SMAP or UMIP, which was only emulated.
- A framebuffer above 4 GiB, and RGB pixel order in a real boot. A stride that differs from the width runs in QEMU only by using a part of the screen, because no display of QEMU has one.
- Mice and keyboard lights on real hardware, and one USB device that is a keyboard and a mouse at once. QEMU has none with the boot protocol for both, so only the parser of the descriptors is tested with one.
- Ctrl+C between two stages of a pipeline in a running system. The moment can't be hit on purpose, so unit tests of the process table cover it.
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
| 2026-12-24 | Test programs are embedded in the kernel with the guest tests only. The released kernel has none | It starts `init` from the root volume |
| 2026-12-24 | The tables below the upper root entries are allocated at boot, for 512 KiB at most | Address spaces never need an update when the kernel maps something |
| 2026-12-24 | The kernel chooses the addresses that `Map` returns, in a window of 64 MiB | It bounds the page tables that a process can use |
| 2026-12-24 | The kernel allocates nothing on its heap for a process, and gives them no memory from the last 1024 free frames. Their kernel stacks may use about 512 of those | A failed heap allocation stops the kernel, so no program may cause one |
| 2026-12-24 | `Log` takes one line of printable ASCII, and the console indents what doesn't fit in a row | A program can't forge kernel lines, as lines of the serial log, which the tests judge, or on the screen. A serial terminal that wraps lines can still show such text at the start of a row |
| 2026-12-24 | User access is checked in the page tables and faults in the copy are caught as well | The check gives errors without a fault, and the second step holds if the mapping changes after it |
| 2026-12-25 | The I/O APIC is used for the PS/2 keyboard only, and only if its interrupt is edge triggered | Everything else has messages or is polled. A level-triggered line would have to be masked until the driver has run |
| 2026-12-25 | PCI's interrupt pins aren't used. MSI-X is preferred to MSI, with one vector for each device | Pins are shared and need the ACPI interpreter for their routing. Drivers poll if a device has no messages |
| 2026-12-25 | Interrupt handlers only wake threads | Drivers can use locks that don't mask interrupts, and handlers stay short |
| 2026-12-25 | `DmaBuffer` leaks when it is dropped, and freeing it is `unsafe` | A device that hasn't provably stopped may still write to it |
| 2026-12-25 | Disk requests go through buffers of the driver | Callers can pass any memory. It costs a copy, which is small beside the disk |
| 2026-12-25 | AHCI runs one command at a time | An error then belongs to that command, and no log has to be read from the drive |
| 2026-12-25 | 30 s for a transfer, 60 s for a flush, two tries | A disk may have to spin up, and the ATA standard lets a flush take longer than 30 s |
| 2026-12-25 | A boot waits at most 60 s for an NVMe controller, whatever it asks for | The register allows nine hours |
| 2026-12-25 | The first flush after a reset fails if there were writes before it | The driver can't tell a reset from a loss of power that emptied the disk's cache. The filesystem must know that writes which had succeeded can be missing. The driver can't repeat them |
| 2026-12-25 | A SATA write counts only if the adapter says that all bytes were moved | The specification asks adapters to count. If a real one doesn't, writes fail visibly instead of losing data |
| 2026-12-25 | The PS/2 controller is probed even if ACPI says that it is missing | That flag is often wrong. The probe has a time limit |
| 2026-12-25 | The PS/2 driver starts after the USB drivers | Firmware may play a PS/2 keyboard for a USB one until the USB driver has taken over |
| 2026-12-25 | One thread for each USB controller | Commands and enumeration run in order without locks. Keys wait for at most one device's setup |
| 2026-12-25 | USB hubs left out of M5 | They need split transactions and an event endpoint of their own. Built-in keyboards are mostly PS/2 or at a port of the controller |
| 2026-12-25 | The 82574L as the physical network card | QEMU emulates it and Intel publishes its datasheet, so the driver can be tested. It exists on PCI Express cards, not in laptops |
| 2026-12-25 | Its link never goes to a power saving state | The specification update says that the card can hang there |
| 2026-12-25 | Received frames wait in a queue of 256 behind the ring | The card gets its buffers back at once |
| 2026-12-25 | All PCI buses are searched, not only those behind the first one | Finding the root buses otherwise needs the ACPI interpreter. Asking an empty bus is cheap |
| 2026-12-25 | MarrowFS is copy-on-write with two superblocks, not journaled | There is no replay code, data is as safe as metadata, and every crash leaves the state of one commit |
| 2026-12-25 | No list of free blocks on the disk. A mount finds them by walking the trees | The list can't disagree with the files, and lost blocks come back at the next mount. The price is a slower mount of large volumes |
| 2026-12-25 | All changes stay in memory until a commit has succeeded | After `WritesLost` everything can be written again |
| 2026-12-25 | A volume whose trees are damaged is mounted read-only | What is intact can still be copied |
| 2026-12-25 | Open files can't be removed | Files without a name would need clean-up after a crash |
| 2026-12-25 | The kernel refuses `.` and `..`, and has no working directory | The runtime of programs can handle both, and the kernel has less to check |
| 2026-12-25 | No interface for several filesystems | There is only one. FAT32 may need one in M10 |
| 2026-12-25 | DMA buffers are copied in words of 8 bytes | Measured with 16 MiB through the system calls in QEMU: copying took 38 to 47% of the time byte by byte, and 8 to 12% in words. Writes went from 19 to 41 MiB/s to 67 to 71 |
| 2026-12-25 | Failing writes are tested with a disk inside the guest tests, not with QEMU's `blkdebug` | The guest test decides which write fails and when the disk works again |
| 2026-12-25 | A directory that has a name twice refuses every change of that name | The kernel looks a name up to see whether the file is open. The removal has to find the same file |
| 2026-12-25 | `make run` locks its disk for as long as QEMU runs | A second run would replace the file under the first machine, whose writes would then be lost |
| 2026-12-25 | The current directory is kept by the runtime, and a child gets it as its first argument | Kernel paths stay absolute, so there is no `..` to resolve and no directory that a process keeps busy |
| 2026-12-25 | A child gets the three descriptors that `Start` names, and no others | No end of a pipe stays open by accident, so nothing has to be closed after a start |
| 2026-12-25 | A process may end those of its session except the shell, and `init` may end all others | It needs no users, and no program can take the shell or `init` away |
| 2026-12-25 | When a shell ends, the kernel ends the rest of its session | No later shell may end those programs, so they would stay until the next boot |
| 2026-12-25 | A group has the foreground only while somebody outside of it waits for one of its processes | A script that leaves a program in the background would otherwise take the terminal away from the shell |
| 2026-12-25 | The last 8 process entries and the last 8 pipes are for `init` and the shells | A program that uses up all others can't keep the user from running commands |
| 2026-12-25 | The terminal is in the kernel, and its line editor in a crate without hardware access | Every program gets the same editing. M9 can connect the same code to a window |
| 2026-12-25 | `info` lines and those of `Log` go only to serial once the boot is complete | They would run through the output of the shell on the screen |
| 2026-12-25 | If `init` fails or ends, the kernel reports it and doesn't start it again | It would most likely fail the same way |
| 2026-12-25 | `cp` and `mv` refuse a second source with the same target | The first one would be lost without a message |
| 2026-12-25 | Tests of CPU share run with QEMU's `-icount` | The guest's clock then follows its instructions. Pauses of the host had made one test fail and hidden a defect from another |
| 2026-12-26 | The protocols are a crate that gets time, frames and random numbers from outside | All of it runs in host tests, with a clock that the test moves and a link that fails as it says |
| 2026-12-26 | All memory of the network is allocated at boot | No packet can make the kernel run out of memory |
| 2026-12-26 | Sockets have calls of their own and share `Read`, `Write` and `Close` with pipes | Every program that reads its input works over a connection, and `serve` can run any of them |
| 2026-12-26 | Fragments are dropped | TCP and the datagrams here never need them, and putting packets together is a common source of flaws |
| 2026-12-26 | Resets, acknowledgements and `SYN` are checked as in RFC 5961, and ARP learns only from answers to its own requests | Somebody who can't see the traffic can't end or change a connection |
| 2026-12-26 | Half-open connections are counted apart from the backlog, up to 32 for each listener | With one count for both, a burst of 18 connections to `serve` lost some that their owners believed to be open |
| 2026-12-26 | A new connection of a program may take the place of a half-open one if the table is full | A flood of `SYN` can't keep the user from opening connections |
| 2026-12-26 | A socket for all addresses survives the loss of the card's address | It still works for 127.0.0.1 and for the next address |
| 2026-12-26 | `SetTimeout` limits the whole call, and all that share a socket have one limit | The limit belongs to the socket, as its position belongs to a file |
| 2026-12-26 | The sender thread looks for work itself before it sleeps, and its own changes don't wake it | Otherwise it never slept while a timer was near |
| 2026-12-26 | A lease under a minute is refused | The client renews at most every 30 seconds, whatever the server says |
| 2026-12-26 | If the CPU has no random numbers, the key comes from the jitter of two clocks, with a warning | The network works in every virtual machine, and the log says what is weaker |
| 2026-12-26 | The harness has a virtual host that uses the same crate for TCP, and QEMU's network as a second one | The first can fail and attack as the test says. The second shows that the TCP also works with a foreign one |
| 2026-12-26 | `make run` gives the machine a network card, and forwards ports only from 127.0.0.1 | The network can be tried, and nobody else on the host's network can reach the guest |
| 2026-12-26 | The stack looks for one machine at a time, and packets and connections take turns | Otherwise traffic to machines that don't exist takes every free place in the ARP table, and a new connection never sends its first segment |
| 2026-12-26 | An address that is being asked for keeps its place in the ARP table | If it lost its place to the next one, more than 32 of them would push each other out and ask without end |
| 2026-12-26 | Packets of closed sockets share one part of the queue | A new socket can't inherit the errors or use up the share of the one before it |
| 2026-12-26 | The new process itself logs the start of `init`, before its program runs | A program that ends at once could be logged before its own start |
| 2026-12-26 | The compositor, window manager and login screen are one user program. The kernel knows no windows | A fault in it ends one program, and `init` starts it again. The kernel only checks rectangles, copies pixels and hands over input |
| 2026-12-26 | The kernel copies to the framebuffer, and no program maps it | Stride and pixel format stay in one place, a panic can always draw, and there are no half-drawn frames of a program that was ended |
| 2026-12-26 | One channel is one window, and the desktop gives it to the program at the start | There are no window numbers that a program could guess |
| 2026-12-26 | The desktop maps the surfaces of programs for reading only, and takes only pixels from them | A program can change its surface at any time, and every value is a valid pixel |
| 2026-12-26 | Users are numbers, with rights for the owner and for all others. No groups | It covers what the tasks of a laptop need, and each check is one line |
| 2026-12-26 | Programs with `RUNS_AS_OWNER` are `/bin/admin` and `/bin/user` only | Everything else that needs the system goes through them, with a password |
| 2026-12-26 | Argon2id with 19 MiB, 2 passes and 1 lane | A setting that OWASP recommends. It takes about a second in QEMU and far less on a real CPU |
| 2026-12-26 | Failures are counted on the disk before the password is checked | Neither a restart nor ending the check early saves an attempt |
| 2026-12-26 | Volumes from before M9 mount, belong to the system, and get version 2 with their first commit | Files stay readable, no user can change what nobody owned, and an older kernel refuses the volume and doesn't lose the owners |
| 2026-12-26 | A machine without a screen boots and uses the serial port. Without a mouse all of the desktop works with the keyboard | Both are tested. If the desktop fails three times, the login takes over the screen as text |
| 2026-12-26 | `/system/startup` with the word `shell` starts a shell of the system and no login | The cases from before M9 go on unchanged. Only the system can write the file, and no image has it |
| 2026-12-26 | Shared memory counts for the account that was logged in, also under `admin` | Otherwise a user could take the machine's memory through a program that runs as the system |
| 2026-12-26 | Ctrl+C spares the process that a terminal was made for, as it spares the shell | It ends with its window instead |
| 2026-12-26 | Num Lock is on after the start | Keypads gave digits before, and laptops without one ignore it |
| 2026-12-26 | A window that takes no messages loses pointer movement first, and is told a new size only after it has drawn the last one | The desktop never waits for a program, and fast resizing doesn't fill the queue |
| 2026-12-26 | After an outage of the link a transfer goes on within about 40 ms. The 5 s that were seen in M8 were those of the test's own clock | The host test now allows 1 s instead of 10 |
