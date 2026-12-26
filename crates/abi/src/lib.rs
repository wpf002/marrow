//! The contract between the kernel and user programs: call numbers, error codes, limits and the
//! layout of the user address space.
//!
//! A program calls the kernel with `syscall`. The number is in `rax` and the arguments are in
//! `rdi`, `rsi`, `rdx`, `r10`, `r8` and `r9`. The result is in `rax`, where a negative value is an
//! [`Error`]. The CPU overwrites `rcx` and `r11`. The kernel preserves every other general
//! register, the flags and the FPU state. The segment registers `ds`, `es`, `fs` and `gs` can become
//! zero at any time.
//!
//! A program starts at its ELF entry point with the stack pointer at [`layout::STACK_TOP`]. After
//! [`Call::Start`], `rdi` is [`layout::ARGUMENTS_START`] and `rsi` is the length of the argument block
//! there. After [`Call::Spawn`] and [`Call::SpawnFile`], `rdi` is their argument. Every other general
//! register is zero.
#![cfg_attr(not(test), no_std)]

mod desktop;
mod files;
mod network;
mod processes;
mod users;

pub use desktop::{
    InputKind, RawDisplay, RawInputEvent, RawPair, RawPollEntry, RawRectangle, Readiness, buttons,
    modifiers,
};
pub use files::{FileKind, OpenFlags, Origin, RawDirectoryEntry, RawFileStatus};
pub use network::{
    Address, DatagramKind, LeaseState, NAME_SERVERS, NetworkMode, RawNetworkConfiguration,
    RawNetworkStatus, RawSocketAddresses, SocketAddress,
};
pub use processes::{
    ExitStatus, InvalidExitStatus, ProcessState, RawExitStatus, RawPipe, RawProcessEntry,
    RawStartRequest, StartFlags,
};
pub use users::{Access, FIRST_USER, LAST_USER, Mode, SAME_MODE, SAME_USER, SYSTEM_USER};

/// Where the parts of a process lie. Everything else in the lower half stays unmapped.
pub mod layout {
    pub const PAGE_SIZE: u64 = 4096;

    /// User memory lies in `USER_START..USER_END`. Page 0 is never mapped. Neither is the last page
    /// of the lower half, so the address after any instruction is canonical.
    pub const USER_START: u64 = PAGE_SIZE;
    pub const USER_END: u64 = 0x0000_7fff_ffff_f000;

    /// The segments of a program must lie in `IMAGE_START..IMAGE_END`.
    pub const IMAGE_START: u64 = 0x0040_0000;
    pub const IMAGE_END: u64 = 0x4000_0000;

    /// [`Call::Map`](super::Call::Map) hands out pages in `MAP_START..MAP_END`.
    pub const MAP_START: u64 = 0x0000_0010_0000_0000;
    pub const MAP_END: u64 = MAP_START + 64 * 1024 * 1024;

    /// The argument block of [`Call::Start`](super::Call::Start) lies here, in pages that can be read
    /// and written but not executed. What follows it in its last page is zero.
    pub const ARGUMENTS_START: u64 = 0x0000_0020_0000_0000;

    /// [`Call::MapSharedMemory`](super::Call::MapSharedMemory) maps objects in
    /// `SHARED_START..SHARED_END`.
    pub const SHARED_START: u64 = 0x0000_0030_0000_0000;
    pub const SHARED_END: u64 = SHARED_START + 1024 * 1024 * 1024;
    /// The page below `STACK_BOTTOM` is never mapped, so an overflow faults.
    pub const STACK_TOP: u64 = 0x0000_7fff_fff0_0000;
    pub const STACK_SIZE: u64 = 64 * 1024;
    pub const STACK_BOTTOM: u64 = STACK_TOP - STACK_SIZE;
}

/// What one process can use at most.
pub mod limits {
    /// Pages of all segments of a program together.
    pub const IMAGE_PAGES: u64 = 1024;
    /// Pages that a process has from [`Call::Map`](super::Call::Map) at one time.
    pub const MAPPED_PAGES: u64 = 1024;
    /// Processes in total, counting those that nobody has waited for.
    pub const PROCESSES: usize = 64;
    /// Children that run or that nobody has waited for. Those that `init` took over don't count.
    pub const CHILDREN: usize = 16;
    /// Bytes in one [`Call::Log`](super::Call::Log).
    pub const LOG_BYTES: usize = 200;
    /// Bytes in the name of a program.
    pub const NAME_BYTES: usize = 32;
    /// Bytes in a path.
    pub const PATH_BYTES: usize = 1024;
    /// Bytes in the name of a file or directory.
    pub const FILE_NAME_BYTES: usize = 112;
    /// Files and directories that a process has open at one time.
    pub const OPEN_FILES: usize = 32;
    /// Bytes that one [`Call::Read`](super::Call::Read) or [`Call::Write`](super::Call::Write)
    /// moves.
    pub const TRANSFER_BYTES: usize = 64 * 1024;
    /// Bytes in the argument block of a program.
    pub const ARGUMENT_BYTES: usize = 32 * 1024;
    /// Bytes that a pipe holds before its writer has to wait.
    pub const PIPE_BYTES: usize = 16 * 1024;
    /// Characters in a line that is typed at a terminal, without its end.
    pub const LINE_BYTES: usize = 1024;
    /// TCP connections in total, counting those that no program has any more.
    pub const CONNECTIONS: usize = 64;
    /// Sockets in total that wait for connections.
    pub const LISTENERS: usize = 16;
    /// Open connections that one of them keeps until a program accepts them. Those that are half open
    /// when it is full can still join.
    pub const BACKLOG: usize = 16;
    /// Connections of one of them whose peer hasn't answered yet.
    pub const HALF_OPEN: usize = 32;
    /// Sockets for UDP and ICMP echo in total.
    pub const DATAGRAM_SOCKETS: usize = 32;
    /// Bytes in one datagram. More would need several packets.
    pub const DATAGRAM_BYTES: usize = 1472;
    /// Bytes in the name of a machine.
    pub const HOST_NAME_BYTES: usize = 253;
    /// Addresses that a name is resolved to. A name with more loses the rest.
    pub const RESOLVED_ADDRESSES: usize = 8;
    /// Channels in total.
    pub const CHANNELS: usize = 32;
    /// Messages that wait in one direction of a channel.
    pub const CHANNEL_MESSAGES: usize = 32;
    /// Bytes in one message.
    pub const MESSAGE_BYTES: usize = 128;
    /// Objects of shared memory in total. A process can also have that many mappings of them.
    pub const SHARED_OBJECTS: usize = 64;
    /// Bytes of all shared memory objects that one process has made. All together can take half of
    /// the memory that was free after the boot, and those of one user who isn't the system half of
    /// that.
    pub const SHARED_BYTES: u64 = 128 * 1024 * 1024;
    /// Entries in one [`Call::Poll`](super::Call::Poll).
    pub const POLL_ENTRIES: usize = 32;
    /// Rectangles in one [`Call::Present`](super::Call::Present).
    pub const RECTANGLES: usize = 32;
    /// Events that one [`Call::ReadInput`](super::Call::ReadInput) gives.
    pub const INPUT_EVENTS: usize = 64;
    /// Terminals for windows. That of the machine isn't among them.
    pub const TERMINALS: usize = 12;
    /// What the size of such a terminal can be.
    pub const TERMINAL_COLUMNS: core::ops::RangeInclusive<u64> = 20..=512;
    pub const TERMINAL_ROWS: core::ops::RangeInclusive<u64> = 4..=256;
    /// Bytes in one [`Call::Random`](super::Call::Random).
    pub const RANDOM_BYTES: usize = 256;
    /// Processes of one user who isn't the system.
    pub const USER_PROCESSES: usize = 48;
    /// TCP connections of one user who isn't the system.
    pub const USER_CONNECTIONS: usize = 48;
}

/// Paths are absolute, UTF-8 and at most [`limits::PATH_BYTES`] long. Repeated slashes and one at the
/// end are ignored. `.` and `..` are refused.
///
/// Changes to files are safe once a later [`Call::Sync`] has succeeded. Until then a loss of power
/// can undo them, the latest ones first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Call {
    /// `(code)`: ends the process. Only the low 32 bits of the code count. Never returns.
    Exit = 0,
    /// `(text, length)`: writes one line to the kernel log. Bytes that aren't printable ASCII are
    /// replaced.
    Log = 1,
    /// `()`: lets other threads run first.
    Yield = 2,
    /// `(nanoseconds)`: waits at least that long.
    Sleep = 3,
    /// `()`: returns the caller's process id, which is never zero and never used again.
    ProcessId = 4,
    /// `()`: returns the nanoseconds since the kernel started its clock.
    Clock = 5,
    /// `(byte_length)`: maps that many bytes of zeroed memory, rounded up to whole pages, that can
    /// be read and written but not executed. Returns the address.
    Map = 6,
    /// `(address, byte_length)`: takes back whole pages from [`Call::Map`]. The range may cover
    /// part of a mapping or several. Changes nothing if a page in it isn't mapped.
    Unmap = 7,
    /// `(name, name_length, argument)`: starts a program as a child and returns its process id.
    Spawn = 8,
    /// `(process_id, status)`: waits until that child has ended and writes its [`RawExitStatus`].
    /// Each child can be waited for once.
    Wait = 9,
    /// `(path, path_length, flags)`: opens a file or directory with [`OpenFlags`] and returns the
    /// lowest free descriptor. Descriptors are closed when their process ends.
    Open = 10,
    /// `(descriptor)`: makes the descriptor free again.
    Close = 11,
    /// `(descriptor, buffer, length)`: reads from the position on, moves it, and returns the number
    /// of bytes. That is 0 at the end of the file. At most [`limits::TRANSFER_BYTES`] of the length
    /// are used, and that part of the buffer must be valid even if the file ends before.
    Read = 12,
    /// `(descriptor, buffer, length)`: writes at the position, moves it, and returns the number of
    /// bytes. That is the length or [`limits::TRANSFER_BYTES`], if that is less. A gap between the
    /// end of the file and the position reads as zeros.
    Write = 13,
    /// `(descriptor, offset, origin)`: moves the position by a signed offset from an [`Origin`] and
    /// returns it. It can lie past the end of the file, but not before the start. The only one for
    /// a directory is offset 0 from the start, which lets [`Call::ReadDirectory`] start again.
    Seek = 14,
    /// `(path, path_length, status)`: writes the [`RawFileStatus`].
    Status = 15,
    /// `(descriptor, status)`: writes the [`RawFileStatus`].
    StatusOfOpen = 16,
    /// `(descriptor, entry)`: writes the next [`RawDirectoryEntry`] and returns 1, or returns 0
    /// after the last. An entry that is there from the first call to the last is returned once.
    ReadDirectory = 17,
    /// `(path, path_length)`
    MakeDirectory = 18,
    /// `(path, path_length)`: removes a file or an empty directory that nobody has open.
    Remove = 19,
    /// `(old_path, old_length, new_path, new_length)`: moves a file or directory. A file replaces
    /// a file that nobody has open. At every moment, and after a loss of power, the new path leads
    /// to one of both files.
    Rename = 20,
    /// `()`: returns once all changes so far, by all processes, would survive a loss of power. After
    /// an error they are still there, and a later call that succeeds covers them too.
    Sync = 21,
    /// `(path, path_length, argument)`: as [`Call::Spawn`], with the executable in that file.
    SpawnFile = 22,
    /// `(request)`: starts the program that a [`RawStartRequest`] describes as a child and returns its
    /// process id.
    Start = 23,
    /// `(status, nanoseconds)`: waits until any child has ended, writes its [`RawExitStatus`] and
    /// returns its process id, or returns 0 if none ends in that time. With 0 nanoseconds it never
    /// waits, and with `u64::MAX` it has no limit. Gives [`Error::NoSuchChild`] if there is no child.
    WaitAny = 24,
    /// `(process_id)`: ends a process, which gets [`ExitStatus::Terminated`]. It is over once its
    /// parent's wait returns, and runs no instruction of its program after this call. A process can end
    /// itself and those of its user, and one of the system can end all others. Nobody can end `init`.
    Terminate = 25,
    /// `(ends)`: makes a pipe and writes the descriptors of its ends as a [`RawPipe`].
    ///
    /// A read waits until there is something, and returns 0 once the pipe is empty and nobody has the
    /// other end. A write waits for room until everything is in the pipe. If nobody can read any more,
    /// it returns how much went in before, or [`Error::BrokenPipe`] if that is nothing.
    Pipe = 26,
    /// `(descriptor, buffer, length)`: reads from a terminal like [`Call::Read`], and lets the user
    /// bring back earlier lines that were read with this call.
    ReadLine = 27,
    /// `(process_id, entry)`: writes the [`RawProcessEntry`] of the process with the lowest id above
    /// that one and returns 1, or returns 0 if there is none.
    NextProcess = 28,
    /// `(peer, nanoseconds)`: opens a TCP connection and returns its descriptor once the peer has
    /// accepted it. Nothing is left if that fails or takes longer. All calls for the network take a
    /// socket address by value, as [`SocketAddress::to_bits`] gives it. A time limit of 0 never waits,
    /// `u64::MAX` is none, and one that passes gives [`Error::TimedOut`].
    ///
    /// [`Call::Read`] waits until something has arrived and returns 0 once the peer has ended its
    /// data. [`Call::Write`] waits for room until everything is queued. An error after a part of that
    /// makes it return the length of the part.
    Connect = 29,
    /// `(local, backlog)`: opens a socket that waits for TCP connections. The address is one of this
    /// machine, or zeros for all. With port 0 the kernel chooses one, which
    /// [`Call::SocketAddresses`] tells. Up to `backlog` connections, at most [`limits::BACKLOG`], wait
    /// for [`Call::Accept`].
    Listen = 30,
    /// `(descriptor, peer)`: waits for a connection, returns its descriptor and writes the peer's
    /// address as [`SocketAddress::to_bytes`] gives it.
    Accept = 31,
    /// `(kind, local)`: opens a socket for a [`DatagramKind`]. The address is as for
    /// [`Call::Listen`].
    OpenDatagram = 32,
    /// `(descriptor, buffer, length, peer)`: sends one datagram of at most
    /// [`limits::DATAGRAM_BYTES`]. Waits only while too many wait to be sent. Returns the length.
    SendTo = 33,
    /// `(descriptor, buffer, length, sender)`: waits for a datagram, writes the sender's address as
    /// [`Call::Accept`] does, and returns the number of bytes copied. The rest of a longer datagram is
    /// lost.
    ReceiveFrom = 34,
    /// `(descriptor)`: tells the peer of a connection that no more data comes. Reading goes on.
    ShutDown = 35,
    /// `(descriptor, nanoseconds)`: how long each later call may wait for this socket. It counts for
    /// all processes that share it. A new socket has no limit.
    SetTimeout = 36,
    /// `(descriptor, addresses)`: writes the [`RawSocketAddresses`] of a socket.
    SocketAddresses = 37,
    /// `(name, length, addresses, nanoseconds)`: writes up to [`limits::RESOLVED_ADDRESSES`]
    /// addresses of a machine and returns how many there are. The memory must have room for all.
    Resolve = 38,
    /// `(status)`: writes a [`RawNetworkStatus`].
    NetworkStatus = 39,
    /// `(configuration)`: replaces the network configuration by a [`RawNetworkConfiguration`].
    /// Connections and sockets that used an address that goes away fail with
    /// [`Error::Unreachable`].
    ConfigureNetwork = 40,
    /// `(entries, count, nanoseconds)`: waits until something in an array of up to
    /// [`limits::POLL_ENTRIES`] [`RawPollEntry`] is ready, writes what is ready into each entry, and
    /// returns how many have any. Returns 0 after that time. The time counts as for
    /// [`Call::WaitAny`]. Channels, ends of pipes, terminals and the display can be waited for.
    Poll = 41,
    /// `(ends)`: makes a channel and writes the descriptors of its two ends as a [`RawPair`].
    CreateChannel = 42,
    /// `(descriptor, message, length, attached)`: sends 1 to [`limits::MESSAGE_BYTES`] bytes to the
    /// other end, with another reference to a shared memory object unless `attached` is `u32::MAX`.
    /// Never waits: a full queue gives [`Error::WouldBlock`], and [`Error::BrokenPipe`] means that
    /// nobody has the other end.
    Send = 43,
    /// `(descriptor, buffer, attached)`: takes the oldest message into a buffer of
    /// [`limits::MESSAGE_BYTES`] bytes, writes the new descriptor of its shared memory or `u32::MAX`
    /// to the `u32` at `attached`, and returns the length. Never waits: [`Error::WouldBlock`] means
    /// that there is none yet, and [`Error::BrokenPipe`] that none can come any more. A message whose
    /// descriptor finds no place stays, with [`Error::LimitReached`].
    Receive = 44,
    /// `(byte_length)`: makes an object of zeroed memory, rounded up to whole pages, and returns its
    /// descriptor. The memory is free again when no descriptor, message or mapping has it.
    CreateSharedMemory = 45,
    /// `(descriptor, is_writable)`: maps a whole object to be read, or with 1 also to be written, and
    /// returns the address. It stays mapped when the descriptor is closed.
    MapSharedMemory = 46,
    /// `(address)`: takes back a mapping of [`Call::MapSharedMemory`].
    UnmapSharedMemory = 47,
    /// `(display)`: takes the screen and all input, writes a [`RawDisplay`] and returns a
    /// descriptor. Only the system can do this. [`Error::Busy`] means that somebody has it, and
    /// [`Error::NotFound`] that the machine has no usable screen. The kernel shows its own text again
    /// once the descriptor is closed.
    OpenDisplay = 48,
    /// `(display, shared_memory, rectangles, count)`: copies up to [`limits::RECTANGLES`]
    /// [`RawRectangle`]s to the screen from an object that holds all its pixels without gaps, row by
    /// row, and nothing else. None may be empty or reach outside the screen.
    Present = 49,
    /// `(display, events, count)`: writes up to `count` [`RawInputEvent`]s, at most
    /// [`limits::INPUT_EVENTS`], and returns how many there were. Never waits.
    ReadInput = 50,
    /// `(columns, rows, ends)`: makes a terminal and writes a [`RawPair`]: the side for a window and
    /// the side for programs.
    ///
    /// The window writes keys as a terminal at a serial line sends them. That never waits, and what
    /// doesn't fit is lost. It reads what is to be shown: printable ASCII, tabs, line feeds, and the
    /// bytes that move the cursor back and erase the rest of a row. When its side is closed, programs
    /// read the end of the input, their writes give [`Error::BrokenPipe`], and all processes whose
    /// terminal it was are ended.
    CreateTerminal = 51,
    /// `(descriptor, columns, rows)`: tells a terminal the size of its window, whose side the
    /// descriptor must be.
    ResizeTerminal = 52,
    /// `(descriptor, buffer, length)`: as [`Call::Read`] on a terminal, which shows nothing of the
    /// line except its end. The kernel keeps no copy.
    ReadSecret = 53,
    /// `(path, path_length, owner, mode)`: changes the owner and the [`Mode`] of a file or directory.
    /// `u32::MAX` leaves one as it is. The owner can change the mode. Only the system can change the
    /// owner, which takes away [`Mode::RUNS_AS_OWNER`] unless a mode is given too, and set that bit.
    SetAccess = 54,
    /// `()`: returns the user of the caller, and in the upper 32 bits the one who started it.
    UserId = 55,
    /// `(buffer, length)`: fills up to [`limits::RANDOM_BYTES`] bytes with numbers that nobody can
    /// guess.
    Random = 56,
}

impl Call {
    pub const ALL: [Self; 57] = [
        Self::Exit,
        Self::Log,
        Self::Yield,
        Self::Sleep,
        Self::ProcessId,
        Self::Clock,
        Self::Map,
        Self::Unmap,
        Self::Spawn,
        Self::Wait,
        Self::Open,
        Self::Close,
        Self::Read,
        Self::Write,
        Self::Seek,
        Self::Status,
        Self::StatusOfOpen,
        Self::ReadDirectory,
        Self::MakeDirectory,
        Self::Remove,
        Self::Rename,
        Self::Sync,
        Self::SpawnFile,
        Self::Start,
        Self::WaitAny,
        Self::Terminate,
        Self::Pipe,
        Self::ReadLine,
        Self::NextProcess,
        Self::Connect,
        Self::Listen,
        Self::Accept,
        Self::OpenDatagram,
        Self::SendTo,
        Self::ReceiveFrom,
        Self::ShutDown,
        Self::SetTimeout,
        Self::SocketAddresses,
        Self::Resolve,
        Self::NetworkStatus,
        Self::ConfigureNetwork,
        Self::Poll,
        Self::CreateChannel,
        Self::Send,
        Self::Receive,
        Self::CreateSharedMemory,
        Self::MapSharedMemory,
        Self::UnmapSharedMemory,
        Self::OpenDisplay,
        Self::Present,
        Self::ReadInput,
        Self::CreateTerminal,
        Self::ResizeTerminal,
        Self::ReadSecret,
        Self::SetAccess,
        Self::UserId,
        Self::Random,
    ];

    pub fn from_number(number: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|call| *call as u64 == number)
    }
}

/// Why a call failed. A failed call has changed nothing.
///
/// Files are changed in memory first. A call that needs room there makes all earlier changes safe
/// before it starts, and if that fails, returns the reason. So any call that changes a file can give
/// the errors of [`Call::Sync`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum Error {
    UnknownCall = -1,
    /// A buffer isn't entirely in user memory that is mapped with the needed permission.
    BadAddress = -2,
    /// A length is zero or misaligned, or a range isn't one that the call accepts.
    InvalidArgument = -3,
    /// A buffer, a path or a name in it is longer than the call accepts.
    TooLong = -4,
    /// No program has this name.
    NoSuchProgram = -5,
    /// The process id isn't that of a child that can be waited for.
    NoSuchChild = -6,
    /// The process or the system has as many of these as it can have.
    LimitReached = -7,
    OutOfMemory = -8,
    /// The program's file isn't a valid executable.
    BadExecutable = -9,
    /// Nothing is open under this descriptor, or it wasn't opened for this.
    BadDescriptor = -10,
    NotFound = -11,
    AlreadyExists = -12,
    /// A directory is needed, and this is a file.
    NotDirectory = -13,
    /// A file is needed, and this is a directory.
    IsDirectory = -14,
    DirectoryNotEmpty = -15,
    /// The path is relative, has `.` or `..` in it, or holds control characters or bytes that aren't
    /// UTF-8.
    BadPath = -16,
    /// The disk or the directory is full.
    NoSpace = -17,
    FileTooLarge = -18,
    /// The file or directory is open, or it is the root.
    Busy = -19,
    /// The filesystem can't be changed.
    ReadOnly = -20,
    /// The disk failed at a request.
    DiskFailed = -21,
    /// The disk may have lost changes that it had accepted. The kernel still has them, and writes
    /// them again with the next [`Call::Sync`].
    WritesLost = -22,
    /// The disk holds something that MarrowFS never writes.
    Corrupted = -23,
    /// There is no root filesystem.
    NoFilesystem = -24,
    /// The caller may not do this to that process, group or terminal.
    NotPermitted = -25,
    /// No process with this id runs.
    NoSuchProcess = -26,
    /// Nobody can read what is written to this pipe.
    BrokenPipe = -27,
    /// Ctrl+C was pressed during this read. The line so far is gone.
    Interrupted = -28,
    /// The descriptor isn't one of a terminal.
    NotTerminal = -29,
    /// A pipe or terminal has no position.
    NotSeekable = -30,
    /// There is no network card, or it has no address yet.
    NoNetwork = -31,
    /// No route leads to the address, or a machine on the way or at its end says that the packet
    /// can't arrive. A connection also ends with this if the address of its own end is taken away.
    Unreachable = -32,
    /// The other machine has nothing at this port.
    ConnectionRefused = -33,
    /// The other end has given up the connection. What was sent last may be lost.
    ConnectionReset = -34,
    /// Nothing happened within the time limit, or the other end has stopped answering.
    TimedOut = -35,
    /// Another socket has this port, or the address isn't one of this machine.
    AddressInUse = -36,
    /// The name servers say that the name doesn't exist or has no address.
    NoSuchName = -37,
    /// The call would have to wait, and it never does.
    WouldBlock = -38,
}

impl Error {
    pub const ALL: [Self; 38] = [
        Self::UnknownCall,
        Self::BadAddress,
        Self::InvalidArgument,
        Self::TooLong,
        Self::NoSuchProgram,
        Self::NoSuchChild,
        Self::LimitReached,
        Self::OutOfMemory,
        Self::BadExecutable,
        Self::BadDescriptor,
        Self::NotFound,
        Self::AlreadyExists,
        Self::NotDirectory,
        Self::IsDirectory,
        Self::DirectoryNotEmpty,
        Self::BadPath,
        Self::NoSpace,
        Self::FileTooLarge,
        Self::Busy,
        Self::ReadOnly,
        Self::DiskFailed,
        Self::WritesLost,
        Self::Corrupted,
        Self::NoFilesystem,
        Self::NotPermitted,
        Self::NoSuchProcess,
        Self::BrokenPipe,
        Self::Interrupted,
        Self::NotTerminal,
        Self::NotSeekable,
        Self::NoNetwork,
        Self::Unreachable,
        Self::ConnectionRefused,
        Self::ConnectionReset,
        Self::TimedOut,
        Self::AddressInUse,
        Self::NoSuchName,
        Self::WouldBlock,
    ];
}

/// The value of `rax` after a call. A successful result must be below 2^63.
pub fn encode_result(result: Result<u64, Error>) -> u64 {
    match result {
        Ok(value) => {
            debug_assert!(value <= i64::MAX as u64, "{value:#x} would read as an error");
            value
        }
        Err(error) => error as i64 as u64,
    }
}

/// `None` if `value` is negative but no known error.
pub fn decode_result(value: u64) -> Option<Result<u64, Error>> {
    if value <= i64::MAX as u64 {
        return Some(Ok(value));
    }
    Error::ALL.into_iter().find(|error| *error as i64 as u64 == value).map(Err)
}

const _: () = {
    use layout::*;
    assert!(USER_START <= IMAGE_START && IMAGE_END <= MAP_START);
    assert!(MAP_END <= ARGUMENTS_START);
    assert!(
        ARGUMENTS_START + (limits::ARGUMENT_BYTES as u64) < SHARED_START && STACK_TOP <= USER_END
    );
    assert!(SHARED_END < STACK_BOTTOM && limits::SHARED_BYTES < SHARED_END - SHARED_START);
    assert!(limits::MAPPED_PAGES * PAGE_SIZE <= MAP_END - MAP_START);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_name_their_calls() {
        for (number, call) in (0..).zip(Call::ALL) {
            assert_eq!(Call::from_number(number), Some(call));
        }
        assert_eq!(Call::from_number(57), None);
        assert_eq!(Call::from_number(1 << 32), None);
        assert_eq!(Call::from_number(u64::MAX), None);
    }

    #[test]
    fn results_survive_the_register() {
        for result in Error::ALL.map(Err).into_iter().chain([Ok(0), Ok(i64::MAX as u64)]) {
            assert_eq!(decode_result(encode_result(result)), Some(result));
        }
        assert_eq!(encode_result(Err(Error::BadAddress)), 0xffff_ffff_ffff_fffe);
        assert_eq!(decode_result(1 << 63), None);
        assert_eq!(decode_result(-39_i64 as u64), None);
    }
}
