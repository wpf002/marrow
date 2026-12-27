# Architecture

This describes the intended design. [STATUS.md](STATUS.md) says which parts exist.

## Boot

1. UEFI firmware starts `\EFI\BOOT\BOOTX64.EFI`, built from `boot/` for `x86_64-unknown-uefi`.
2. The loader reads `\marrow\kernel.elf` from the partition it was started from and validates the ELF headers.
3. It selects a GOP framebuffer mode and records the framebuffer address, stride and pixel format. If there is no screen, or its mode can't be drawn to, it says so and goes on without one.
4. It builds new page tables, exits boot services, collects the final memory map, loads CR3 and jumps to the kernel.
5. The kernel receives a pointer to `BootInfo`, a `#[repr(C)]` struct defined in `crates/bootinfo`. A magic value and version are checked before any other field is read.
6. The kernel loads its own GDT, TSS and IDT, then its own page tables. The loader's tables also cover holes and device memory, so they serve only until then.
7. It finds the local APIC through ACPI, calibrates its timer and the clock, and starts the scheduler. The boot code goes on as the thread `main`. It starts the drivers. A device that is missing or fails is reported and left out. It mounts the root filesystem, and starts `/bin/init` from it as [First process](#first-process) says. If the filesystem fails, the kernel logs a warning and goes on. If anything else but a driver fails, it logs the reason and stops.

## Virtual memory

| Range | Use | Flags |
|---|---|---|
| `0x0000_0000_0000_0000` to `0x0000_7fff_ffff_ffff` | User space, one address space per process. See [Processes](#processes) | Per segment, never W+X |
| `0xffff_8000_0000_0000` upward | Direct map of RAM. Holes, reserved and device memory are left out | RW, NX. Read-only for ACPI memory and for frames with kernel text or rodata |
| `0xffff_c000_0000_0000` upward | Kernel heap, grown on demand | RW, NX |
| `0xffff_d000_0000_0000` upward | Kernel stacks in slots of 64 pages. The lowest page of a slot is the unmapped guard page. The boot stack has slot 0 | RW, NX |
| `0xffff_e000_0000_0000` upward | Device MMIO: the framebuffer, then device registers, each range behind an unmapped page | RW, NX, uncached |
| `0xffff_ffff_8000_0000` upward | Kernel image | Text RX, rodata R, data RW+NX |

- Page 0 is never mapped.
- `EFER.NXE` and `CR0.WP` are always on. SMEP, SMAP and UMIP are enabled when CPUID reports them.
- Kernel mappings live in the upper half of every address space without the user bit. At boot, every root entry from the heap's base up gets its table, and the direct map never changes afterwards. So a new address space copies the upper half of the root table once and sees every later kernel mapping.
- `CR4`, `EFER`, `DR7`, the local descriptor table and the `SYSENTER` registers are set to known values at boot, so nothing that firmware left on, such as `FSGSBASE` or `OSXSAVE`, reaches user code.

## Kernel

A monolithic kernel. Drivers run in ring 0. It uses one CPU; other cores stay parked.

| Module | Responsibility |
|---|---|
| `arch` | GDT, TSS, IDT, exception and interrupt entry, context switch, local APIC, I/O APIC, port I/O, CPU features |
| `interrupts` | What each interrupt vector does |
| `sync` | Locks that are safe against interrupts and preemption |
| `memory` | Physical frame allocator, page tables, heap, user address spaces, checked access to user memory |
| `time` | Calibration, clock, timer ticks |
| `task` | Threads, preemptive scheduler, wait queues |
| `process` | Process table, starting, ending and waiting |
| `programs` | The programs embedded in the kernel image |
| `syscall` | Entry path, argument validation, dispatch |
| `drivers` | PCI, storage, network, input, framebuffer |
| `fs` | Paths, open files, and the mounted MarrowFS volume |
| `net` | ARP, IPv4, ICMP, UDP, TCP, DHCP, DNS |

Dependencies run downward: `syscall` uses `process`, `fs` and `net`; those use `task`, `memory` and `drivers`; `arch` depends on none of them. The exceptions are the two entry paths, which call `log`, `interrupts`, `process` and `syscall` to handle what arrived, and `arch::request_reschedule`, which raises a vector that `interrupts` defines.

### Interrupts

Double fault, NMI, page fault, debug exception and machine check handlers run on separate IST stacks, so a kernel stack overflow hits its guard page and is reported, and nothing depends on the user's stack pointer right after `SYSCALL`. These stacks start in the kernel image, because exceptions are handled before memory can be allocated, and move to guarded stacks once it can.

An exception report gives the vector, error code, CR2, CR3 and all registers. Panics use the same path: serial first, then the screen, then the line `[panic] halted` on serial. It waits for no lock. If the interrupted code held the log lock, the report clears the screen and uses a console of its own. A fault during a report, such as a panic with no stack left for formatting, is reported on serial only and ends with `[panic] halted while reporting`.

After a complete report nothing more is written, even if an NMI wakes the halted CPU.

The legacy PIC is remapped and masked. The local APIC is used through its registers in memory, at the address that the MADT gives. All 256 vectors have a gate:

| Vector | Use | End of interrupt |
|---|---|---|
| 0 to 31 | CPU exceptions and NMI. Fatal in the kernel. In user mode they end the process, except NMI, double fault and machine check, which are always fatal | None |
| `0x40` to `0x5f` | Devices, one vector for each interrupt line | Before the waiting threads are woken |
| `0xe0` | Timer | Before the scheduler runs, which may switch threads |
| `0xe1` | Raised by `int` to give up the CPU | None |
| `0xff` | Spurious | None |
| Others | Counted and ignored. The firmware may have left one pending | Only if the APIC has the vector in service |

Interrupt handlers run on the kernel stack of the interrupted thread with interrupts masked, and never log. For a device they only wake the threads that wait for its `InterruptLine`, and those do the work.

PCI devices send their interrupts as MSI-X or MSI messages. PCI's shared interrupt pins aren't used: a driver whose device has no messages polls, by waiting for its line with a short timeout. The I/O APIC is used for the interrupts of the PS/2 keyboard and mouse only.

A page fault or debug exception from user mode arrives on an IST stack, but handling it can block. The entry code therefore first moves the frame to the kernel stack of the thread. Every entry clears the direction and alignment check flags, because the second one suspends SMAP and may be set by a program or by an interrupted copy of user memory.

### Time

The time stamp counter and the APIC timer are both measured at boot against the ACPI power management timer. Two windows of 50 ms in a row must agree, and every wait is bounded, so a missing or stuck reference gives an error. `time::now()` is computed from the time stamp counter. It doesn't depend on ticks, because ticks merge while interrupts are masked or a host doesn't run the virtual CPU.

### Threads

- The scheduler is preemptive round robin. The timer ticks 100 times a second, and each tick ends the slice of the running thread. An idle thread halts the CPU when nothing else can run.
- A thread has a guarded stack of 8 pages and an entry in a fixed table of 1024, one for each stack slot. Starting one takes nothing from the heap. The next thread to run frees the stack of a finished one, before `join` returns.
- `task::exit` runs no destructors, so memory owned by values on the stack is lost. Returning from the entry function drops everything.
- A switch saves `rbx`, `rbp`, `r12` to `r15` and the stack pointer. The interrupt entry saves all general registers, which covers the rest when a thread is preempted.
- The kernel is compiled without floating point. `CR0.TS` is set while a kernel thread runs, which turns any such instruction into exception 7.
- A switch from or to a process also saves or restores its FPU state, loads its page tables or the kernel's, sets the stack for entries from user mode, and clears `ds`, `es`, `fs` and `gs`.
- `task::sleep` wakes at the first tick at or after its deadline. `WaitQueue::wait_until` checks its condition and queues the thread with interrupts masked, so no wakeup is lost. `wait_until_timeout` does the same and gives up at a deadline.

### Locks

`SpinLock` masks interrupts while it is held. The log's outputs use `ThreadLock`, which only disables preemption, because a line takes milliseconds on a real UART. A tick that arrives meanwhile takes effect when the lock is released. With one CPU nobody ever waits for a lock: taking one that is already held panics, and so does giving up the CPU while holding one. `kernel/src/sync/mod.rs` gives the lock order.

### Processes

A process is one thread with an address space of its own. `crates/abi` holds the layout, limits, call numbers and error codes that kernel and programs share.

| Range | Use | Flags |
|---|---|---|
| `0x40_0000` to `0x4000_0000` | Segments of the program, at most 1024 pages | R, RX or RW. Never W+X |
| `0x10_0000_0000`, 64 MiB | Pages from the `Map` call, at most 1024 at a time | RW, NX |
| `0x20_0000_0000`, at most 32 KiB | The argument block of `Start` | RW, NX |
| `0x7fff_ffef_0000` to `0x7fff_fff0_0000` | Stack, with an unmapped page below | RW, NX |

- There are at most 64 processes, and 16 children for each. The kernel keeps nothing on its heap for a process, and gives processes no memory from the last 1024 free frames. Only the kernel stacks of their threads, 8 pages each and about 512 in total, may come from those. A program that comes from a file is on the heap while it is loaded.
- Process ids are never reused. A parent waits for each child once. Children that have ended go with their parent. `init` adopts the running ones and has to wait for them. Without `init` they free themselves.
- The last 8 entries of the process table can only be used by `init` and the programs that it started itself, and a user who isn't the system can have 48 processes. So a login can still start something when a program has filled the rest.
- Everything a process had is free again when the wait for it returns: frames, page tables, kernel stack and table entry.
- User frames are cleared before a program can see them.
- Programs may use x87, MMX, SSE and SSE2. The state is saved with `FXSAVE` and restored with `FXRSTOR` at every switch, never lazily. AVX is off.
- `crates/elf` checks executables for the loader and the kernel. It bounds every offset and address, and rejects segments that overlap, are writable and executable, or lie outside the allowed range, and entry points outside code.
- `Start` and `SpawnFile` start a program from a file, which is read completely first. `Spawn` finds programs by name that are embedded in the kernel image. Only the kernel with the guest tests has any.

An exception in user mode ends the process with a line such as `[info] process 3 (hello) killed: exception 14 (page fault), error code 0x5, address 0x…, rip 0x…`, and its parent gets the vector as the status.

#### Descriptors

A descriptor names a file or directory, a terminal or the side of its window, one end of a pipe or a channel, a shared memory object, the display, or a socket. By convention 0 is the standard input, 1 the standard output and 2 the standard error. `Start` names the three descriptors of the caller that the child gets in these places. A child gets no others, so no end of a pipe can stay open by accident. After `Spawn` and `SpawnFile` a program has none.

Open files are in one table of the kernel. A descriptor points to an entry there, so a child shares the position with its parent, and commands of a script that write to one file follow each other. An entry is free again when the last descriptor is closed.

A pipe holds 16 KiB. Reading waits for data and writing waits for room, both asleep. Reading gives 0 once nobody has the other end, and writing gives `BrokenPipe`. There are at most 64 pipes, of which only `init` and the programs that it started itself can make the last 8, and a program can't take the kernel's memory reserve with them.

#### Groups, sessions and ending processes

- A group is what the user starts with one command: all processes of a pipeline, and what they start. A session is what one login started, see [Sessions](#sessions). Both stay the same for an adopted process.
- `Terminate` lets a process end itself and all processes of its user. The system can end all others too, except `init`.
- When the first process of a session ends, the kernel ends the rest of the session with the status `Terminated`.
- A process that is to end runs no further instruction in user mode. It ends in the kernel on its way back to user mode. Sleeping, and waiting for a child, a pipe or a terminal, are cut short. Waiting for the disk isn't, because that always ends. What a process had is freed the same way, however it ends.
- A process that is to end can't start another one, so ending a session or group reaches all of it. After Ctrl+C the parent can't add processes to that group either, and `Start` gives `Interrupted`.

#### First process

After the kernel has logged `boot complete`, it starts `/bin/init` from the root filesystem, with the terminal as descriptors 0 to 2. If there is no root filesystem, or the file is missing or no executable, or `init` ends, the kernel says so on the screen and in the log. It then goes on without `init`, since restarting a program that has just failed on its own would only repeat that.

`init` keeps the programs under [Start](#start) running and waits for every child it has. It starts each at most once a second.

### Terminal

The terminal is a device of the kernel that takes keys and shows text. The shell knows it only as a descriptor. Besides the one of the machine there can be terminals whose keys come from a window and whose text goes there, with the same line editor.

- Keys come from the serial port and, while no desktop has the screen, from every keyboard. Text goes to the screen and to the serial port. Characters that aren't printable ASCII, a line feed or a tab are shown as `?`, so programs can't send control sequences.
- `Read` gives at most one line, once Enter is pressed. A line has up to 1024 characters. Ctrl+D on an empty line gives 0 bytes, which means the end of the input.
- The line is edited while a program reads. What is typed before that is kept and shown then, so it never mixes with the output of the program before. The keys are Left, Right, Home, End, Backspace, Delete, Ctrl+A, Ctrl+E, Ctrl+U and Ctrl+K. The line takes up one row. A longer one scrolls sideways within the columns of the terminal. When a window changes its size, the line is drawn again, in a row of its own if it no longer fits.
- An unfinished line is dropped when another group gets the foreground. Its reader learns that at once.
- `ReadSecret` shows nothing of the line, keeps it out of the history, and wipes it once it has been read.
- `ReadLine` also offers Up and Down for earlier lines. Only the shell uses it, so the input of other programs isn't in its history.
- `crates/terminal` holds the line editor, the history and the decoder for the escape sequences of a serial terminal. It has no access to hardware and is tested on the host.
- One group has the terminal in the foreground. Others can write, but a read gives `NotPermitted`. `Start` can put the child's group there if the caller or the child has the terminal as a descriptor, so Ctrl+C also ends a command whose three streams are files. The foreground goes back to the caller's group once nobody outside the group waits for a running process of it. What a command leaves behind then runs on in the background, together with all groups that got the foreground from it.
- Ctrl+C ends all processes of that group with the status `Interrupted`. If it is the group of the first process of the session, the shell, nothing ends. The line that it reads is dropped and the read gives `Interrupted`.
- Ctrl+\\ ends all processes of the session except the first one. That gets rid of programs that start new groups to escape Ctrl+C.
- Output goes through a buffer that a thread of the kernel empties a small part at a time. A writer sleeps while the buffer is full, so writing takes no more than its share of the CPU.
- Kernel messages start on a line of their own. After the boot, those of the level `info` and the lines of `Log` go only to the serial port.

### System calls

User code enters through `SYSCALL`. The number is in `rax`, arguments in `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9`, and the result in `rax`. Negative results are error codes. `rcx` and `r11` are lost, and every other general register, the flags and the FPU state are preserved. `ds`, `es`, `fs` and `gs` can become zero at any time.

| Call | Arguments | Result |
|---|---|---|
| `Exit` | Code | None |
| `Log` | Text, length up to 200 | 0. Bytes that aren't printable ASCII become `?` |
| `Yield` | | 0 |
| `Sleep` | Nanoseconds | 0 |
| `ProcessId` | | The caller's id |
| `Clock` | | Nanoseconds since the clock started |
| `Map` | Bytes | Address of cleared pages |
| `Unmap` | Address, bytes | 0 |
| `Spawn` | Name, length, argument | Id of the child |
| `Wait` | Id, address for the status | 0 |
| `Open` | Path, length, flags | Descriptor |
| `Close` | Descriptor | 0 |
| `Read` | Descriptor, buffer, length | Bytes read. 0 at the end of the file |
| `Write` | Descriptor, buffer, length | Bytes written, which can be fewer. They are safe after `Sync` |
| `Seek` | Descriptor, offset, origin | New position |
| `Status` | Path, length, address for the status | 0 |
| `StatusOfOpen` | Descriptor, address for the status | 0 |
| `ReadDirectory` | Descriptor, address for an entry | 1, or 0 after the last entry |
| `MakeDirectory` | Path, length | 0 |
| `Remove` | Path, length | 0. Takes files and empty directories |
| `Rename` | Old path, length, new path, length | 0. Replaces a file by a file |
| `Sync` | | 0 once all changes so far are safe |
| `SpawnFile` | Path, length, argument | Id of the child |
| `Start` | Address of a request: path, argument block, three descriptors, flags, group, session, user | Id of the child |
| `WaitAny` | Address for the status, nanoseconds | Id of the child, or 0 if none ended in that time |
| `Terminate` | Id | 0 |
| `Pipe` | Address for two descriptors | 0 |
| `ReadLine` | Descriptor, buffer, length | Bytes read, as `Read` |
| `NextProcess` | Id, address for an entry | 1, or 0 after the last process |
| `Connect` | Socket address, nanoseconds | Descriptor of an open connection |
| `Listen` | Socket address, backlog | Descriptor. With port 0 the kernel chooses one |
| `Accept` | Descriptor, address for the peer | Descriptor of a connection |
| `OpenDatagram` | Kind, socket address | Descriptor for UDP or ICMP echo |
| `SendTo` | Descriptor, buffer, length, socket address | Length |
| `ReceiveFrom` | Descriptor, buffer, length, address for the sender | Bytes copied. The rest of a longer datagram is lost |
| `ShutDown` | Descriptor | 0. Ends the data to the peer, and reading goes on |
| `SetTimeout` | Descriptor, nanoseconds | 0 |
| `SocketAddresses` | Descriptor, address for both ends | 0 |
| `Resolve` | Name, length, address for 8 addresses, nanoseconds | Number of addresses |
| `NetworkStatus` | Address for the status | 0 |
| `ConfigureNetwork` | Address of a configuration | 0 |
| `Poll` | Address of entries, count up to 32, nanoseconds | Number of entries that are ready, or 0 after that time |
| `CreateChannel` | Address for two descriptors | 0 |
| `Send` | Channel, message, length 1 to 128, descriptor to attach or `u32::MAX` | 0. `WouldBlock` if the queue is full |
| `Receive` | Channel, buffer of 128 bytes, address for the attached descriptor | Length. `WouldBlock` if the queue is empty, `BrokenPipe` if nothing comes any more |
| `CreateSharedMemory` | Bytes | Descriptor |
| `MapSharedMemory` | Descriptor, 0 to read or 1 to write too | Address |
| `UnmapSharedMemory` | Address | 0 |
| `OpenDisplay` | Address for the size | Descriptor. `Busy` if another process has it |
| `Present` | Display, shared memory, address of rectangles, count up to 32 | 0 |
| `ReadInput` | Display, address for events, count up to 64 | Number of events. 0 if there are none |
| `CreateTerminal` | Columns 20 to 512, rows 4 to 256, address for two descriptors | 0 |
| `ResizeTerminal` | The window's side, columns, rows | 0 |
| `ReadSecret` | Descriptor, buffer, length | Bytes read, as `Read`. The terminal shows nothing of the line |
| `SetAccess` | Path, length, owner or `u32::MAX`, mode or `u32::MAX` | 0 |
| `UserId` | | The caller's user, and in the upper 32 bits the one who started it |
| `Random` | Buffer, length up to 256 | 0 |

- Paths are absolute. `.` and `..` are refused, so programs resolve them themselves. Repeated slashes and one at the end are ignored.
- A process has at most 32 descriptors. The lowest free number is used first.
- The kernel knows no current directory. It is the first string of the argument block, and the runtime puts it before relative paths and resolves `.` and `..`. MarrowFS has no links, so this gives the same result as in the kernel, and the kernel's checks of paths stay short.
- A `Sync` that fails says why: `WritesLost`, `DiskFailed`, `ReadOnly` or `Corrupted`. Any later one that succeeds covers the same changes too.
- A socket address is one register: the IPv4 address in the lowest 32 bits and the port above it. A time limit of 0 never waits, and `u64::MAX` waits without a limit.
- `SYSCALL` leaves the user's stack pointer in place. With one CPU, the entry code finds the kernel stack through a static, so the kernel needs no `swapgs`. Interrupts are masked until the stack is switched.
- The way back is always `iretq`. `SYSRET` can fault in ring 0 on a return address that isn't canonical, and runs in ring 0 on the user's stack. The last page of the lower half is never mapped, so the address after a `SYSCALL` is always canonical.
- Every user pointer and length is checked for overflow, for lying in the user range, and for mapped pages with the needed permission. Data is copied through one pair of functions, `copy_from_user` and `copy_to_user`. No other code uses a user address. A page fault in the copy instruction makes the call fail, and a fault anywhere else in the kernel is fatal.

### Drivers

`drivers::init` runs once, on the thread `main`. It finds the PCI Express configuration space through the ACPI table MCFG and searches all buses that it names, because no bridge leads to the further root buses of some machines. Each function goes to the first driver in `PCI_DRIVERS` that matches it. Without an MCFG there are no PCI devices.

- `PciDevice` stands for one function and belongs to its driver. It maps BARs, turns on memory access by the device, and routes interrupts.
- `DmaBuffer` is physically contiguous memory for a device. Its contents are read and written with volatile accesses only, because the device can change them at any time. Dropping one leaks it. `release` frees it and is `unsafe`, because the caller must have stopped the device.
- `wait_for` polls a condition with a time limit. No wait for hardware goes without one.
- Disks implement `BlockDevice` and network cards `NetworkDevice`. The rest of the kernel uses only these.

What a device says is untrusted. Indexes, lengths, ids and offsets are read once, checked, and then used. There is no IOMMU, so a device that writes to memory it wasn't given can't be stopped.

A device that fails while its driver sets it up is reported as a `[warning]`, cut off from memory and left out. The boot goes on.

#### Keyboards and mice

All keyboards give one stream of `KeyEvent`s: a key code, whether it was pressed or released, the modifiers, and the character on the US layout. A key counts as down until every keyboard has released it. Unplugging a keyboard releases its keys. Up to 256 events wait for a reader.

- A key that is held repeats after a pause, and starts again with each new key. The kernel does this for all keyboards alike, and what a keyboard repeats by itself changes nothing.
- Caps Lock, Num Lock and Scroll Lock count for all keyboards, and all show the same lights. Num Lock is on after the start. While it is off, the keypad gives arrows, Home, End, Page Up, Page Down, Insert and Delete.
- All mice move one pointer. A button counts as down until every mouse has released it, and unplugging a mouse releases its buttons. Movement that nobody has read yet is added up.

- PS/2: the driver looks for the controller even if the ACPI tables say that there is none, discards what the firmware left in it, and tests the controller and both ports. The controller translates to scan code set 1. A mouse at the second port is asked for its wheel. One that is out of step is set up again. Interrupts come through the I/O APIC. If they can't be routed there, or until the first one arrives, the driver polls.
- USB: the xHCI driver has one thread for each controller, which runs commands, watches the ports and sets up devices one after another. It drives keyboards and mice with the boot protocol at the controller's own ports, also if one device has both, and leaves all others alone. The wheel is read where the report has a fourth byte for it. A device's memory is freed once the controller has confirmed that its slot is disabled.

#### Disks

`disk/` holds what NVMe and AHCI share. A request copies its data through one of the slots of a controller, each a buffer of 128 KiB, so callers can pass any address and length in whole sectors. Longer requests are split.

- NVMe: one pair of I/O queues with up to 16 commands at once. Each namespace with sectors of 512 or 4096 bytes and no metadata is a disk.
- AHCI: one command at a time for each drive, and the others wait in software. Native command queuing isn't used.

A waiting thread also takes in the answers for others, and the one that notices a fault recovers the device while the rest wait. A command without an answer in time makes the driver reset the device. Requests that the reset interrupts are repeated. One that is the reason for two resets fails, and a device that stays silent four times in a row is given up. A transfer that was disturbed on the cable is repeated once. What the disk itself refuses isn't repeated.

`flush` returns once all earlier writes are safe. A reset may mean that the disk was without power or restarted by itself. The next `flush` then fails once with `WritesLost` if there were writes since the last one. A flush that failed has the same effect, so one owner must do all flushes of a disk, one after another. A SATA drive that was connected again gets no command until its identity has been compared with that of the drive before.

#### Network cards

Each card has one thread, which moves arrived frames from the card's ring into a queue of 256 frames. A slow reader therefore loses frames, which are counted, and never stops the card. Sending copies the frame into the ring and returns, or says that the ring is full. Frames shorter than 60 bytes are padded.

- virtio-net: the modern PCI interface with one queue in each direction and no offloads.
- Intel 82574L (`e1000e` in QEMU): legacy descriptors, one queue in each direction, and one MSI-X vector.

### Networking

`crates/netstack` holds all protocols. It is `no_std`, does no input or output, starts no threads and reads no clock: every call gets the time, frames go in and come out as bytes, and random numbers come from a seed. On the host it runs in unit tests over a simulated link, and in `tools/xtask` as the other machine of the QEMU cases. `kernel/src/net` connects it to a card, to threads and to the system calls.

A frame from the network can hold anything. Every length is checked before it is used, every table and queue has a fixed size, and the work for one frame is bounded. All memory is allocated when the kernel starts the stack, about 4 MiB, so no traffic can use up the kernel's heap.

```
programs    Read, Write, SendTo, …
               │
sockets     connections, listeners, datagram sockets        DNS resolver    DHCP client
               │                                                 │               │
transport   TCP                    UDP ──────────────────────────┴───────────────┘
               │                    │        ICMP
network     IPv4: checks, routing, own addresses ── loopback queue
               │
link        ARP, Ethernet
               │
driver      NetworkDevice
```

#### In the kernel

- The stack lies behind one `SpinLock`. It is held for one frame or one copy of at most 16 KiB, never for a loop over many.
- Two threads serve the card. `network receiver` waits for a frame of the card and hands it to the stack. `network sender` runs the timers, takes one frame after another out of the stack and gives them to the card. It sleeps until the stack's next deadline or until somebody has given the stack something to do. It looks once a second whether the link is up. Without a card only the sender runs, for the loopback.
- Each socket has a wait queue. After each step the stack says which sockets have changed, and the kernel wakes those.
- The first network card that was found is used. Others are reported and left alone. The boot doesn't wait for the network.

#### Random numbers

A generator built on ChaCha20 gives initial sequence numbers, ports, and the ids of DNS and DHCP. Its key comes from `RDSEED`, or `RDRAND` if the CPU lacks the first, mixed with 1024 readings of the time stamp counter taken around reads of the ACPI timer. On a CPU with neither instruction, only those readings and the card's address are left. The kernel then logs a warning, because somebody who knows the machine well might guess the key. In both cases the arrival times of the first frames, and later of some, are mixed in as well.

#### Link and IPv4

- Ethernet II with IPv4 and ARP. Frames for other machines, with VLAN tags or with other types are dropped, so there is no IPv6.
- The ARP cache has 32 entries. An entry is made or changed only by a reply to a request that the stack has sent within the last seconds, from exactly the address that it asked for. Requests by others are answered, but nothing is learned from them, and announcements are ignored. An entry lasts 5 minutes, and is asked for again after 4 if it is in use. A request is repeated twice, a second apart. After that, packets to the address fail as unreachable for 5 seconds.
- An address that is being asked for keeps its entry until the answer or the last request's end, and every entry stays for a second after its last use. If no entry can go, packets to further addresses wait without a request. The stack begins to look for one address at a time. Packets and connections take turns in this, and so do the connections among themselves, so everybody gets one of the places that become free.
- While an address is being resolved, up to 3 packets of sockets wait for it. Echo replies and resets count apart, up to 16 for all addresses. TCP waits without a packet.
- Packets are checked for version, lengths and the header checksum. Those from group addresses, from the loopback network or from an address of this machine are dropped if they came from the card. Options are skipped.
- **Fragments are dropped** and counted. The stack never sends any: TCP limits its segments to the size of a frame, and a datagram has at most 1472 bytes. Packets go out without the "don't fragment" flag, so a router on the way can split them, and there is no search for the path's largest packet.
- The route is the network of the card's address, then the gateway. There is no forwarding. `127.0.0.0/8` and the card's own address lead to the loopback queue, which works without a card.
- ICMP: echo requests are answered, except those to a broadcast address. Echo sockets receive replies. A UDP packet to a port that nobody has gives "port unreachable". Errors are never sent for broadcasts, for fragments or about ICMP errors, and at most 50 a second. An error that arrives counts only if the packet quoted in it is one that a socket may have sent. There are no redirects.

#### UDP and echo sockets

Up to 4 datagrams of a socket wait for the card. When it is closed they still go out, but only 8 for all closed sockets.

A socket keeps up to 16 KiB of arrived datagrams and drops what comes after. A datagram that is longer than the reader's buffer loses the rest. Broadcasts can be received, and sent to `255.255.255.255`.

#### TCP

All states of RFC 9293. A connection has 16 KiB for sending and 32 KiB for receiving, from a pool for 64 connections.

| Subject | Rule |
|---|---|
| Initial sequence number | RFC 6528: a clock of 4 µs plus ChaCha20 of both addresses and ports under a secret key of its own |
| Ephemeral ports | Random among 49152 to 65535 that aren't in use |
| Retransmission | RFC 6298, from 300 ms to 60 s, doubled each time. Segments that were sent twice aren't measured. The connection fails with `TimedOut` after 120 s without progress, or 180 s while it opens |
| Congestion | RFC 5681 slow start, congestion avoidance and fast retransmit, with RFC 6582 fast recovery |
| Flow control | Window without scaling. The receiver announces room only in steps of a segment or half its buffer. A closed window is probed, for as long as the other end answers |
| Small segments | Nagle's rule for the sender. An acknowledgement waits for up to 40 ms or a second full segment |
| Out of order | Kept in place in the receive buffer, with up to 8 gaps |
| Options | The largest segment size. Others are skipped. Without one it is 536 |
| Spoofed segments | RFC 5961: a reset counts only with exactly the next sequence number. One elsewhere in the window, and a `SYN` in an open connection, are answered with an acknowledgement, at most 10 a second for each connection. An acknowledgement of something never sent changes nothing |
| `TIME-WAIT` | 60 s. A reset doesn't end it. A new `SYN` with a higher sequence number does |
| Half-open connections | Up to 32 for each listener, besides its backlog of at most 16 open ones. For one more, the oldest half-open one is dropped, and its peer gets a reset if it answers after that. While the backlog is full, new ones are ignored, and those that are half open can still complete |
| Full table | The oldest connection in `TIME-WAIT` makes room for a new one that a program opens or a peer begins, then the oldest one that no program has any more |

When the last descriptor of a connection is closed, what was written is still sent, followed by `FIN`. If bytes were there that nobody has read, or if more arrive, the peer gets a reset. The remains of such a connection go away after 60 s without progress. Urgent data is treated as ordinary data. Window scaling, timestamps, selective acknowledgements, keep-alive and `SYN` cookies are left out.

#### DHCP

The client runs whenever the card has a link and the mode is `Dhcp`, which is what the system starts with. It uses port 68 itself, and programs can't have that port.

- Discover, request, renew at half of the lease time and rebind at seven eighths, unless the server says otherwise. Waits grow from 4 to 64 seconds, plus or minus a second.
- Before it uses a new address it asks twice with ARP whether another machine has it, declines it if so, and starts again after 10 seconds.
- When the lease ends or the server refuses it, the address goes away, and the connections and sockets that use it fail with `Unreachable`.
- When the link comes back, the client asks for the same address again. If nobody answers within 10 seconds, it goes on with the lease until that ends.
- An answer counts only with the right transaction, hardware address and, after the offer, server. An offer without a usable address, with a netmask that isn't one, or with a lease under a minute is ignored. A gateway outside of the network is left out.

#### DNS

A query goes to up to 3 servers in turn, 2 seconds each and two rounds. Each attempt has a random id and port. An answer counts only if it comes from the server's address and port to that port, with that id and exactly the question. The resolver follows up to 8 aliases, within an answer and by asking again. Compressed names may only point backwards, so every name ends.

The cache has 64 names. An entry lasts as long as the shortest lifetime in the answer, at most a day. Names that don't exist aren't cached. Answers that were cut off are used if they hold an address, and there is no DNS over TCP. Up to 8 queries run at once. `localhost` and addresses in dotted form need no server.

#### Sockets

- A connection, a listener or a datagram socket is a descriptor. A child gets it like any other, and it closes with the last reference. `Read`, `Write` and `Close` work on connections as on pipes. The end of the peer's data reads as 0.
- `Connect`, `Accept`, `Resolve`, `ReceiveFrom`, `Read` and `Write` wait asleep. `SetTimeout` limits the waits on a socket, for everybody who shares it. A process that is ended stops waiting at once.
- `Connect` returns a descriptor only when the connection is open. If it fails or is interrupted, nothing is left.
- Every program can use all ports except 68. Only the system can change the configuration. One user can have 48 of the 64 connections. Beyond that a new one takes the place of the oldest half-open one, or is refused.

### Storage

`crates/marrowfs` holds the format and all logic of MarrowFS. It is `no_std`, knows disks only through a trait, and runs on the host as well: in its tests, in `tools/xtask`, which creates and checks volumes, and later in the installer. A volume lies in a GPT partition with a type GUID of its own.

#### Consistency

MarrowFS is copy-on-write. Nothing that the last commit refers to is ever overwritten. A commit turns all changes since the last one into the new state at once, for data as well as for metadata. After a loss of power the volume holds exactly the state of one commit: the last one that was confirmed, or the one that was being written.

Changes collect in memory. A commit starts when a program calls `Sync`, when the next operation wouldn't fit in the cache or on the disk otherwise, and every 5 seconds. It goes through these steps in this order:

1. Write every changed block to a place that is free in the last commit. The order doesn't matter.
2. Flush the disk.
3. Write the superblock of the new generation over the older of the two superblocks.
4. Flush the disk.
5. Only now release the blocks that the commit before used and this one doesn't.

- An operation is never split between two commits. A `Write` of more than 64 KiB is several operations.
- If step 1 or 2 fails, nothing is lost, because all changes stay in memory. The caller gets the error, and the next commit writes everything again, also after `WritesLost`.
- If step 3 or 4 fails, nobody knows which superblock the disk will have. The volume then changes nothing until the same commit, with the same bytes at the same places, has succeeded.
- So a `Sync` that succeeds confirms all changes before it, including those for which an earlier one failed.
- A mount flushes the disk before the first change. The superblock that it found may still be in the disk's cache only.

A superblock counts if its checksum is right, and the valid one with the higher generation wins. Every pointer to a block holds the CRC-32 of that block, so damage is noticed when the block is read. It gives an error and never wrong data.

#### Format

All numbers are little-endian, and all bytes without a meaning are zero. A block has 4096 bytes. Blocks 0 and 256 are the superblocks, for even and odd generations. They are 1 MiB apart, because a flash drive that loses power can damage what lies beside the block it writes. All others are allocated as needed.

| Superblock | Bytes |
|---|---|
| Magic `MarrowFS`, version 1 or 2, block size | 0, 8 and 12 |
| Number of blocks, generation, volume id | 16, 24 and 32 to 47 |
| Pointer to the inode table, height of its tree | 48 to 63, 64 |
| Number of inodes in the table, a multiple of 32 | 72 |
| CRC-32 of all bytes before it | 4092 |

A pointer has 16 bytes: the block number, the CRC-32 of the block, and four zero bytes. A pointer of zeros stands for blocks that were never written and read as zeros. Files, directories and the inode table are trees. With height 0 the pointer leads to the only data block. Each level above has blocks of 256 pointers, up to height 4.

An inode has 128 bytes: the kind (0 free, 1 file, 2 directory), the height of its tree, the size at byte 8, the pointer at 16, and at 32 the inode of the parent, for directories only. Version 2 adds the owner at 40, the mode at 44, and at 46 a byte that says whether it has an owner. Inode 0 is never used, and inode 1 is the root directory, which is its own parent.

A directory is an array of entries of 128 bytes: the inode at byte 0, the length of the name at 8, the kind at 9, and the name from 16 on. A free entry is all zeros. Entries never move, so a listing continues where it stopped even if the directory changes meanwhile.

Volumes from before M9 have version 1 and no owners. They mount as they are. What has no owner belongs to the system and can be read and run, but not changed, by everybody else. The first commit writes a superblock of version 2, which older kernels refuse. The inodes get their owners only when they are changed. A loss of power during that commit leaves the volume as it was.

The disk has no list of free blocks. A mount walks all trees down to the pointers of the data blocks and marks what they use. This also finds blocks with two owners and pointers that lead outside. It reads one block for each MiB of file data, at most. If the walk fails, the volume is mounted read-only, and what is intact can still be read.

| Limit | Value |
|---|---|
| Volume | 4 MiB to 1 TiB |
| File | 16 TiB, with holes |
| Name | 112 bytes of UTF-8 without `/` and control characters |
| Path | 1024 bytes |
| Entries in a directory | 131072. Finding a name takes time proportional to their number |
| Cache | 4 MiB, allocated at the mount |

The last 64 free blocks are kept for removing files, because that needs new blocks before it frees old ones. There are no hard or symbolic links, and no times. The kernel has no calendar yet.

#### In the kernel

`fs` resolves paths, keeps the mounted volume, and connects it to a `BlockDevice` of the drivers. One lock that lets its waiters sleep covers the volume, so operations run one after another, and one owner does all flushes of the disk. All buffers are allocated at the mount.

The kernel mounts the first partition with the type GUID of MarrowFS as `/`, in the order in which the disks were found. Without one it logs a warning and goes on. There is one volume, and only one kind of filesystem, so there is no table of mounts and no interface for others.

The table of open files of a process is part of its entry in the process table, and disappears when the process ends. A file or directory that is open can't be removed or replaced. The call gives `Busy`.

## Userland

Programs are static ELF files linked against a small runtime in `user/`. It provides arguments, a heap, buffered input and output, files, directories, processes, the current directory, and a message for every error. The heap uses `crates/heap`, as the kernel does, on pages from `Map`. The programs are in `programs/`: `init`, `accounts`, `desktop`, `shell` and `utilities`.

There is no environment. The shell looks for a command without a slash in `/bin`.

### Shell

```
list     = [ and-or { ( ";" | "&" | newline ) and-or } [ ";" | "&" ] ]
and-or   = pipeline { ( "&&" | "||" ) pipeline }
pipeline = command { "|" command }
command  = { NAME "=" word } { word | redirect }
redirect = ( "<" | ">" | ">>" | "2>" | "2>>" ) word | "2>&1"
```

- `'…'` keeps everything. `"…"` keeps everything except `$`, and `\` before `$`, `"`, `\` and a newline. `\` outside quotes keeps the next character, and joins two lines at the end of a line. `#` at the start of a word begins a comment.
- `$NAME`, `${NAME}`, `$?`, `$#` and `$0` to `$9` are replaced, also within `"…"`. The value is never split into words. A word that consists only of unquoted empty values disappears.
- Unquoted parentheses, backquotes and `*` are syntax errors, because they would mean something that the shell can't do. Every other character stands for itself.
- A pipeline has the status of its last command. Without redirection, `&` gives a pipeline an empty input. The shell prints the process ids and goes on.
- A line that ends within quotes, or after `|`, `&&` or `||`, goes on in the next one, with the prompt `> `.
- Builtins: `cd`, `exit`, `true`, `false`. They can't be part of a longer pipeline.
- `sh FILE [ARGUMENT…]` runs a script, `sh -c TEXT [NAME ARGUMENT…]` a text, and `sh` alone reads its standard input. It shows the prompt, the current directory and `$ `, only if that is a terminal. After Ctrl+C ends a command, the rest of the line isn't run, and a script ends.

| Status | Meaning |
|---|---|
| Code of the program, lowest 8 bits | It ended by itself |
| 2 | Syntax error, or wrong use of a builtin or utility |
| 126, 127 | The command can't be started, or doesn't exist |
| 130, 143 | Ended by Ctrl+C, or by `Terminate` |
| 128 + vector | Ended by a CPU exception |

### Utilities

All give 0 if everything worked, 1 if something failed, and 2 for wrong options, unless the table says otherwise. Errors go to the standard error as `name: subject: reason`, and the rest of the arguments is still handled. Options come before the other arguments, single letters can be joined, and `--` ends them. Where a file is optional, none or `-` means the standard input.

| Command | Does |
|---|---|
| `access [-m MODE] [-o USER] PATH…` | Changes the mode, such as `rwxr-x`, or the owner of files. [Users and permissions](#users-and-permissions) says who may |
| `admin COMMAND [ARGUMENT…]` | Runs a command as the system, after the password of an administrator |
| `cat [FILE…]` | Copies files to the output. Like `grep`, `head` and `hexdump`, refuses a file that is its output |
| `connect [-r] [-w SECONDS] HOST PORT` | Opens a TCP connection, sends its input and prints what arrives, until both have ended. `-r`: sends nothing. `-w`: time limit for opening, 30 seconds without it |
| `cp [-r] SOURCE… TARGET` | Copies files, and with `-r` directories. Into `TARGET` if that is a directory. Refuses a source that would replace what an earlier one has written |
| `echo [-n] [WORD…]` | Prints words. `-n`: no line end |
| `grep [-c] [-i] [-n] [-v] TEXT [FILE…]` | Prints lines that contain the text. Status 1 if there are none, 2 after an error |
| `head [-n COUNT] [FILE…]`, `tail` | Prints the first or last lines, 10 without `-n` |
| `help [NAME]` | Lists the commands, or shows one |
| `hexdump [FILE…]` | Prints bytes as hexadecimal numbers and text |
| `kill ID…` | Ends processes |
| `lookup NAME…` | Prints the addresses of names |
| `ls [-l] [PATH…]` | Lists names in the order of their bytes. `-l`: kind, mode, owner and size too |
| `mkdir [-p] PATH…` | Makes directories. `-p`: also those above, and none is an error |
| `mv SOURCE… TARGET` | Moves or renames, with the same rule for several sources |
| `network [off \| dhcp \| static ADDRESS/LENGTH [GATEWAY [SERVER…]]]` | Shows or sets the network configuration |
| `ping [-c COUNT] [-i SECONDS] [-w SECONDS] HOST` | Sends echo requests, 4 without `-c`. Status 1 if nothing came back |
| `ps` | Lists processes with their users |
| `pwd` | Prints the current directory |
| `rm [-f] [-r] PATH…` | Removes files, and with `-r` directories. `-f`: a missing one is no error |
| `serve [-a ADDRESS] PORT` | Accepts one TCP connection and goes on like `connect` |
| `serve [-a ADDRESS] [-n COUNT] PORT COMMAND [ARGUMENT…]` | Starts the command for each connection, up to 8 at once, with the connection as its input and output. `-n`: ends after so many |
| `sleep SECONDS` | Waits. Takes fractions |
| `sort [-n] [-r] [-u] [FILE…]` | Sorts lines by their bytes, or with `-n` by the number at their start |
| `sync` | Makes all changes safe from a loss of power |
| `user [list \| add NAME \| remove NAME \| password [NAME]]` | Lists, adds and removes accounts, or changes a password |
| `wc [-c] [-l] [-w] [FILE…]` | Counts lines, words and bytes |
| `yes [TEXT]` | Prints a line until it is ended |

### Users and permissions

A user is a number. 0 is the system, which `init`, the desktop and the login run as and for which the kernel checks nothing. Accounts start at 1000. There are no groups of users.

- A process has the user of its parent. Only the system can start one as another user. A child of `RUNS_AS_OWNER` runs as the owner of its file, and `UserId` tells it who started it. `/bin/admin` and `/bin/user` are the only such files.
- A file or directory has an owner and a mode: read, write and run for the owner, and the same for everybody else. The owner's own rights count for the owner. Reading a directory lists it, writing it adds, removes and renames entries, and running it leads to what lies below. Rights are checked when a path is resolved and a file is opened, not at each read.
- What a user makes belongs to them, with mode `rw- r--` for files and `rwx r-x` for directories. The owner can change the mode. Only the system can change the owner or set `RUNS_AS_OWNER`, and a write or a new owner takes that bit away.
- `/`, `/bin`, `/home` and `/system` belong to the system, and nobody else can enter `/system`. `init` makes the last two if they are missing and closes `/system` at each start, before anybody can log in. Each account has `/home/NAME`, which is closed to others.
- `Terminate` reaches the caller itself and processes of the same user. The system can end all but `init`. Within one user nothing is protected, because all of that user's programs can change the same files anyway.
- `ConfigureNetwork` and `OpenDisplay` are for the system. One user can have 48 of the 64 processes and 48 of the 64 connections, so the login and the system can always go on.

#### Accounts

`/system/accounts` has one line for each account: name, number, whether it is an administrator, and the password as `argon2id`, version 19, memory, passes, lanes, salt and hash in hexadecimal. Names have 1 to 32 characters out of `a` to `z`, `0` to `9`, `-` and `_`, and begin with a letter. Passwords have 8 to 128 printable ASCII characters.

- The hash is Argon2id (RFC 9106) with 19 MiB, 2 passes and 1 lane, a salt of 16 random bytes and a hash of 32 bytes. `crates/argon2` implements the RFC with BLAKE2b (RFC 7693) and passes the test vectors of both. Its memory is a shared memory object that nobody else has.
- The file is replaced by a rename after a `Sync`, so it is always whole. If it is damaged anyway, or has lost its administrator, nobody can log in, and it never counts as that of a new system.
- Whoever wants to change the files makes `/system/lock-ID` with its own process id and then looks for those of other running processes. If there is one, it takes its own away and tries again, for up to 5 seconds. Of two at the same time at least one sees the other. A process that is ended leaves a file that no longer counts, because no id is used twice, and `init` removes all of them at the start.
- `/bin/authenticate` checks a password or makes an account for the login and the desktop. Name and password come through a pipe, never as arguments, which `ps` could show. An unknown name costs the same time and gives the same answer as a wrong password.
- Each attempt is counted in `/system/failures` before the password is checked, and a right one sets the count back. From the third failure in a row on, the answer waits 1, 2, 4 and so on up to 30 seconds. Unknown names share one count. Attempts at the same time each count, and the count survives a restart.
- Without any account the first screen asks for a name and a password. That account is an administrator. There is no default password.
- `/bin/admin COMMAND` lets an administrator run one command as the system after their password. `/bin/user` lists, adds and removes accounts and changes passwords. Whoever starts them as the system needs no password. An account can be removed when it has no running process and isn't the last administrator. Its files stay, its number is never given to anybody else, and a new account can have the name once `/home/NAME` is empty.

#### Sessions

A session is a process that the system starts with `NEW_SESSION`, everything below it, and what the system adds later. When its first process ends, the kernel ends the rest. The first process of a login on the desktop is `/bin/session`, which waits for its channel to the desktop to close. So logging out, and also a crash of the desktop, ends everything that the user started, whatever user it runs as.

#### Start

`init` keeps two programs running: `/bin/desktop`, if there is a screen, and `/bin/login` at the machine's terminal. While the desktop has the screen, the terminal's text goes only to the serial port, and keyboards belong to the desktop. If the desktop ends three times within ten seconds each, `init` leaves the screen to the terminal, whose login then takes the keyboard. So a machine without a screen is used over the serial port, one without a mouse with the keyboard, and one on which the desktop fails with the terminal.

If `/system/startup` holds the word `shell`, `init` instead starts `/bin/sh` as the system at the terminal and no desktop. Only the system can write the file and no image contains it. The test cases from before M9 add it to their own copy of the image.

### Graphics

`/bin/desktop` is the compositor, the window manager and the login screen in one program that runs as the system. It has the screen, all input, and one channel for each window. The kernel knows no windows: it only provides the display, input events, shared memory, channels and terminals.

- **Display.** One process at a time can open it. It draws into a shared memory object of its own, `width * height` pixels without gaps, and `Present` copies rectangles of that to the framebuffer. The kernel does the copy, so it alone deals with the stride and pixel format of the firmware, and nothing of a program's stays mapped to the hardware. A panic takes the screen back. When the descriptor is closed, the console shows its text again.
- **Shared memory.** An object has a fixed size and is cleared when it is made. Descriptors and mappings hold it, and it is free with the last of them. It can be mapped for reading only, and never for running. The compositor maps window surfaces read-only and takes nothing from them but pixels, for which every value is valid, so nothing that it has checked can change later. All objects together take at most half of the memory that was free at boot, and those made by one process at most 128 MiB.
- **Channels.** Both ends send and receive messages of up to 128 bytes, 32 in each direction. Neither call waits. A message can carry one descriptor for a shared memory object, and nothing else, so channels can't hold each other. `Poll` waits for channels, pipes, terminals and the display together.
- **Windows.** The desktop starts each program with one end of a channel as descriptor 0, and that channel is its one window. There is no other way to get one. A program has no name or number for the window, the pixels or the input of another. `crates/windows` holds the messages, the checks on them, and all rules for stacking, focus, moving and resizing, and is tested on the host.
- **Drawing.** A program draws into its surface and sends the damaged rectangle. It sends the next one after the desktop has said that the last is on the screen. The desktop collects damage, composes the damaged parts in its own memory from back to front with the pointer on top, and presents only those, at most 60 times a second. A pixel changes on the screen only to its final value. Without damage or input the desktop sleeps without a time limit.
- **Programs that misbehave.** A message that breaks a rule closes the window. The desktop takes at most 16 messages from a channel in one round. If the queue to a program is full, pointer movement is dropped and other events are lost. A window that hasn't answered a request to close for 3 seconds can be ended by force. There are at most 12 windows.
- **Size.** Everything is laid out from the size of the screen. From 1400 rows on, fonts and distances are doubled, from 2800 rows on tripled.

| Keys | Do |
|---|---|
| Alt+Tab, Alt+Shift+Tab | Next or previous window |
| Alt+F4 | Close |
| Alt+F7, Alt+F8 | Move or resize with the arrows. Enter keeps the change, Escape takes it back |
| Alt+F10 | Maximize or restore |
| Ctrl+Escape, or the system key | Panel, then Left, Right and Enter |

A window of the terminal has a terminal of the kernel. `CreateTerminal` gives the side of the window and the side of the programs. Keys that are written to the first are edited by the same line editor, and what programs write is read from it. Each terminal has its own keys, line, history, size and foreground group, and there are 12 besides that of the machine. When the window's side is closed, the kernel ends the programs whose terminal it was.

## Testing

A host tool, `tools/xtask`, boots a fresh copy of the disk image in headless QEMU with a time limit. It waits for a completion line on the serial log, captures the screen over QMP, and decodes the text by matching glyph cells. A test passes only if the expected serial and screen lines are present. A timeout, an early exit, an error or panic line from the loader or kernel, or a warning that the case doesn't expect is a failure.

A case can add devices to its machine through a `Rig`, which also prepares their files, acts as their peer while the guest runs, and checks the files after QEMU has ended. A case can boot twice with the same disks.

MarrowFS is tested on the host first. A simulated disk keeps a log of writes and flushes, and the tests build the disk that a loss of power would leave after every single write: with all writes before it, and with any that weren't flushed dropped or reordered. Each of these disks has to mount, pass the full check and hold everything that was synced. Other tests fail every write and flush in turn, fill the disk, and mount volumes with damaged and hostile contents. In QEMU the `files-*` cases use the system calls on NVMe and SATA disks, boot a second time to read the files back, kill QEMU in the middle of writing, and check the volume on the host after each boot.

For disks the host compares the whole image with what the guest should have written. For network cards it is the peer at the other end of the cable, over a socket. Keys are injected over QMP. The cases whose names end in `-6g` take away all memory below 4 GiB before the drivers start, so every address that a device gets needs more than 32 bits.

The cases whose names start with `net-` run the released system. In `net-user-*` its other end is QEMU's own network, which is somebody else's TCP. In the others it is a virtual host in `xtask` at the end of the cable, which serves DHCP and DNS, loses frames, forges them and floods the guest. It has its own code for the frames that it forges, and `crates/netstack` for its connections. The guest tests `net-calls`, `net-leaks` and `net-idle` need no card, because programs reach each other through 127.0.0.1. All of `crates/netstack` is also tested on the host, over a link in memory that drops, repeats, delays and damages packets, with a clock that the test moves.

Tests that run inside the kernel are compiled only with the `guest-tests` feature, into a second kernel and disk image. The host names the test to run through QEMU's fw_cfg item `opt/org.marrowos/test`. The released image has none of this code. Tests of user mode start programs from `user/`, which are embedded only in that second kernel, and compare how each one ended with what it should have run into.

The cases that attack the boundary to the kernel run a second time on an emulated CPU without SMEP, SMAP and UMIP.

A case can expect a fault. The guest first logs the address it is about to use. The case passes only if the first failure line is that exception with the expected error code and address, the report is complete, and the screen shows it too. No fault, another fault, a second one or any error line is a failure.

Every fault case gets an NMI from the host after the report, which must change nothing. Up to four cases run at once. Those that measure time run alone afterwards, with tolerances for a host that stops the virtual CPU.

A supervisor process owns each headless QEMU and stops it when `xtask` ends, also by SIGKILL. QEMU stops by itself if the supervisor is killed.

The `desktop-*` cases press keys and move the mouse over QMP, and read the text of the screen by comparing it with the glyphs of the font at every position. They find windows by their title bars. A case that needs a stride that differs from the width runs with the guest tests, whose kernel can use a part of the screen only, because no display of QEMU has such a stride.

Logic that doesn't touch hardware builds on the host, in `no_std` crates or in the kernel crate itself, and is unit tested there. `crates/paging`, which builds page tables, is shared by the loader and the kernel.

## Third-party crates

| Crate | Used by | Purpose |
|---|---|---|
| `uefi` | `boot/` | UEFI protocol bindings |
| `acpi` | `kernel/` | ACPI table parsing |

No others are allowed, in host tools as well.
