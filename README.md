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

`bootstrap.sh` installs QEMU, or upgrades one older than 10.2, and installs mtools, gptfdisk and the pinned Rust toolchain. It never overwrites existing files.

## Commands

| Command | Action |
|---|---|
| `make build` | Compile the loader and the kernel in release mode |
| `make iso` | Build, then write the disk image `build/marrow.img` |
| `make run` | Build the image and boot it in a QEMU window with the serial console on stdio. Files and accounts are kept, except in `/bin`, which gets the programs of the image |
| `make reset-disk` | Delete the disk of `make run`, so the next one starts afresh |
| `make test` | Run the host unit tests, then boot the released and the guest test image in headless QEMU and check serial output and screen |
| `make guest-test-iso` | Build the kernel with its built-in tests and write `build/marrow-guest-tests.img` |
| `make check-released-kernel` | Check that the released kernel contains no guest tests |
| `make check` | Check formatting and lints |
| `make clean` | Remove build output |
| `make help` | List the targets |

`make iso` writes a raw GPT disk image, not an ISO 9660 file. The image holds a FAT32 EFI system partition and a MarrowFS partition with the root volume.

`make test` leaves the serial log and the screenshot of each QEMU test in `build/test/<case>/`, and the images of the disks that the test used.

`make run` starts a machine with a PS/2 keyboard and mouse, a network card and the image on a SATA disk. The card is on a network that QEMU makes, from which the machine can reach the host and the internet.

## Using the Desktop

`make run` ends its boot at the login screen in the QEMU window. Click into the window to give it the mouse. Ctrl+Option+G gives it back.

The first boot asks for a user name and a password for the first account, which is an administrator. No account and no password come with the image. A name has lower case letters, digits, `-` and `_`, and a password at least 8 characters. After that the screen asks for both at each login. Each wrong password after the second makes the next answer slower, up to 30 seconds.

The panel at the bottom opens **Terminal** and **Files**, shows the open windows and logs out. Logging out ends everything that you started.

| Keys | Effect |
|---|---|
| Ctrl+Escape, or the system key | Go to the panel, then Left, Right and Enter |
| Alt+Tab, Alt+Shift+Tab | Next or previous window |
| Alt+F4, Alt+F10 | Close or maximize the window |
| Alt+F7, Alt+F8 | Move or resize it with the arrows. Enter keeps the change, Escape takes it back |
| Shift+Page Up, Shift+Page Down | Scroll back in Terminal |
| Enter, Backspace | Open what is selected in Files, or go up |
| F2, F5, F6, F7, Delete | Rename, copy, move, new folder and delete in Files |
| Ctrl+R | Read the folder again in Files |

Each user has a folder `/home/NAME` that nobody else can open. In Terminal:

| Command | Effect |
|---|---|
| `user add NAME` | Make another account. Asks for the password of an administrator first |
| `user`, `user remove NAME`, `user password` | List the accounts, remove one, or change your own password |
| `admin COMMAND` | Run one command as the system, such as `admin network off`, after your password |
| `access -m rwxr-x PATH` | Set what the owner and all others may do with a file: read, write and run |

To forget all accounts and files of `make run`, run `make reset-disk`.

## Using the Shell

Terminal runs the shell. The terminal that ran `make` shows a login of its own on the serial port, which leads to the same shell without the desktop. Close the QEMU window to stop the machine, because Ctrl+C in that terminal goes to MarrowOS. Run `sync` first to be sure that the last changes are on the disk. The system also writes them every 5 seconds.

`help` lists the programs, and `help ls` shows the options of one. For example:

```text
/home/ada$ mkdir notes
/home/ada$ echo 'milk and bread' > notes/list
/home/ada$ cat notes/list | grep milk | wc -l
1
```

| Keys | Effect |
|---|---|
| Up, Down | Earlier and later commands |
| Ctrl+C | End the running command |
| Ctrl+D | End of the input. At an empty prompt it ends the shell, and its window or its login with it |
| Ctrl+\\ | End everything that was started from this shell |

`sh file` runs a script. [The architecture document](docs/ARCHITECTURE.md) describes the grammar, the programs with their options and the exit statuses.

### The Network

The system gets an address by DHCP while the shell is already there. In `make run` that takes a few seconds.

| Command | Effect |
|---|---|
| `network` | Show the address, the lease and the counts of frames and sockets |
| `admin network static 10.0.2.20/24 10.0.2.2 10.0.2.3` | Set the address, the gateway and a name server by hand |
| `admin network dhcp`, `admin network off` | Ask for an address again, or give it up |
| `ping 10.0.2.2` | Ask a machine for answers |
| `lookup example.com` | Print the addresses of a name |
| `connect HOST PORT` | Send the input over a TCP connection and print what comes back. `-r` sends nothing |
| `serve PORT COMMAND` | Run a command for each connection, with the connection as its input and output |

In `make run` the host is `10.0.2.2`. To copy a file into the system, run this on the host:

```bash
nc -l 127.0.0.1 7000 < README.md
```

and this in the shell:

```text
/home/ada$ connect -r 10.0.2.2 7000 > readme
```

To reach a server in the system from the host, start it with a port of the host that leads there. The port is open to the host itself only.

```bash
make run FORWARD="8080:80"
```

After `serve 80 cat readme` in the shell, `nc 127.0.0.1 8080` on the host prints the file. `FORWARD` takes several pairs with spaces in between.

The QEMU commands use the UEFI firmware from Homebrew's QEMU. Set `MARROW_FIRMWARE` to the path of another x86_64 firmware image to use that instead.

## Writing a USB Stick

These steps are for macOS. **Writing the image erases everything on the target disk. A wrong disk number destroys another disk's data.**

1. Run `make iso`.
2. Run `diskutil list` before and after plugging in the stick. The entry that appears, marked `external, physical`, is the stick. Note its number. Below, replace `N` in `diskN` and `rdiskN` with it.
3. Unmount the stick:

   ```bash
   diskutil unmountDisk /dev/diskN
   ```

4. Check the number against `diskutil list` again, then write the image:

   ```bash
   sudo dd if=build/marrow.img of=/dev/rdiskN bs=1m
   ```

5. Eject the stick:

   ```bash
   diskutil eject /dev/diskN
   ```

Boot from the stick through the computer's UEFI boot menu with Secure Boot turned off. The loader is not signed.

## Layout

| Path | Contents |
|---|---|
| `boot/` | UEFI loader |
| `kernel/` | Kernel |
| `crates/` | `no_std` libraries shared between components |
| `user/` | The runtime for user programs, `hello`, and the programs of the guest tests |
| `programs/` | `init`, the login and accounts, the desktop with its programs, the shell and the utilities |
| `tools/` | Host-side image builder and QEMU test runner |
| `docs/` | Architecture, roadmap and status |

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [Roadmap](docs/ROADMAP.md)
- [Status](docs/STATUS.md)
