//! Which errors each call can give.

use abi::{Call, Error};

/// Errors of every call with a path.
const fn is_possible_for_path(error: Error) -> bool {
    matches!(
        error,
        Error::BadAddress
            | Error::TooLong
            | Error::BadPath
            | Error::NotFound
            | Error::NotDirectory
            | Error::NoFilesystem
    )
}

/// Errors of a peer.
const fn is_possible_for_socket(error: Error) -> bool {
    matches!(
        error,
        Error::ConnectionRefused | Error::ConnectionReset | Error::TimedOut | Error::Unreachable
    )
}

pub const fn is_possible(call: Call, error: Error) -> bool {
    match call {
        Call::Log => matches!(error, Error::BadAddress | Error::TooLong),
        Call::Map => {
            matches!(error, Error::InvalidArgument | Error::LimitReached | Error::OutOfMemory)
        }
        Call::Unmap => matches!(error, Error::InvalidArgument),
        Call::Spawn => matches!(
            error,
            Error::BadAddress
                | Error::TooLong
                | Error::NoSuchProgram
                | Error::LimitReached
                | Error::OutOfMemory
        ),
        Call::Wait => matches!(error, Error::BadAddress | Error::NoSuchChild),
        Call::SpawnFile => {
            is_possible_for_path(error)
                || matches!(
                    error,
                    Error::IsDirectory
                        | Error::BadExecutable
                        | Error::LimitReached
                        | Error::OutOfMemory
                )
        }
        Call::Start => {
            is_possible(Call::SpawnFile, error)
                || matches!(
                    error,
                    Error::InvalidArgument
                        | Error::BadDescriptor
                        | Error::NotTerminal
                        | Error::NotPermitted
                )
        }
        Call::WaitAny => matches!(error, Error::BadAddress | Error::NoSuchChild),
        Call::Terminate => matches!(error, Error::NoSuchProcess | Error::NotPermitted),
        Call::Pipe => {
            matches!(error, Error::BadAddress | Error::LimitReached | Error::OutOfMemory)
        }
        Call::ReadLine | Call::ReadSecret => {
            matches!(error, Error::BadDescriptor | Error::NotTerminal | Error::BadAddress)
        }
        Call::NextProcess => matches!(error, Error::BadAddress),
        Call::Exit | Call::Yield | Call::Sleep | Call::ProcessId | Call::Clock | Call::UserId => {
            false
        }
        _ => {
            is_possible_for_file_call(call, error)
                || is_possible_for_network_call(call, error)
                || is_possible_for_desktop_call(call, error)
        }
    }
}

/// Whether the call can need a right that only the system or the owner of a file has.
pub const fn is_refused_to_users(call: Call) -> bool {
    is_possible(call, Error::BadPath) || matches!(call, Call::OpenDisplay | Call::ConfigureNetwork)
}

const fn is_possible_for_file_call(call: Call, error: Error) -> bool {
    match call {
        Call::Open => {
            is_possible_for_path(error)
                || matches!(
                    error,
                    Error::InvalidArgument
                        | Error::LimitReached
                        | Error::AlreadyExists
                        | Error::IsDirectory
                        | Error::NoSpace
                )
        }
        Call::Close => matches!(error, Error::BadDescriptor),
        Call::Read => {
            is_possible_for_socket(error)
                || matches!(error, Error::BadDescriptor | Error::BadAddress | Error::IsDirectory)
        }
        Call::Write => {
            is_possible_for_socket(error)
                || matches!(
                    error,
                    Error::BadDescriptor
                        | Error::BadAddress
                        | Error::BrokenPipe
                        | Error::FileTooLarge
                        | Error::NoSpace
                )
        }
        Call::Seek => {
            matches!(error, Error::BadDescriptor | Error::InvalidArgument | Error::NotSeekable)
        }
        Call::Status => is_possible_for_path(error),
        Call::StatusOfOpen => matches!(error, Error::BadDescriptor | Error::BadAddress),
        Call::ReadDirectory => {
            matches!(error, Error::BadDescriptor | Error::BadAddress | Error::NotDirectory)
        }
        Call::MakeDirectory => {
            is_possible_for_path(error) || matches!(error, Error::AlreadyExists | Error::NoSpace)
        }
        Call::Remove => {
            is_possible_for_path(error) || matches!(error, Error::Busy | Error::DirectoryNotEmpty)
        }
        Call::Rename => {
            is_possible_for_path(error)
                || matches!(
                    error,
                    Error::Busy | Error::AlreadyExists | Error::InvalidArgument | Error::NoSpace
                )
        }
        Call::Sync => matches!(error, Error::NoFilesystem),
        _ => false,
    }
}

const fn is_possible_for_network_call(call: Call, error: Error) -> bool {
    match call {
        Call::Connect => {
            is_possible_for_socket(error)
                || matches!(error, Error::InvalidArgument | Error::LimitReached | Error::NoNetwork)
        }
        Call::Listen | Call::OpenDatagram => matches!(
            error,
            Error::InvalidArgument | Error::LimitReached | Error::AddressInUse | Error::NoNetwork
        ),
        Call::Accept => matches!(
            error,
            Error::BadDescriptor | Error::BadAddress | Error::LimitReached | Error::TimedOut
        ),
        Call::SendTo | Call::ReceiveFrom => {
            is_possible_for_socket(error)
                || matches!(
                    error,
                    Error::BadDescriptor
                        | Error::BadAddress
                        | Error::InvalidArgument
                        | Error::TooLong
                        | Error::NoNetwork
                )
        }
        Call::ShutDown => {
            is_possible_for_socket(error)
                || matches!(error, Error::BadDescriptor | Error::BrokenPipe)
        }
        Call::SetTimeout => matches!(error, Error::BadDescriptor),
        Call::SocketAddresses => matches!(error, Error::BadDescriptor | Error::BadAddress),
        Call::Resolve => matches!(
            error,
            Error::BadAddress
                | Error::TooLong
                | Error::InvalidArgument
                | Error::LimitReached
                | Error::NoNetwork
                | Error::TimedOut
        ),
        Call::ConfigureNetwork => matches!(error, Error::BadAddress | Error::InvalidArgument),
        Call::NetworkStatus => matches!(error, Error::BadAddress),
        _ => false,
    }
}

const fn is_possible_for_desktop_call(call: Call, error: Error) -> bool {
    match call {
        Call::Poll | Call::Present => matches!(
            error,
            Error::BadAddress | Error::BadDescriptor | Error::InvalidArgument | Error::TooLong
        ),
        Call::CreateChannel => {
            matches!(error, Error::BadAddress | Error::LimitReached | Error::OutOfMemory)
        }
        Call::Send => matches!(
            error,
            Error::BadAddress
                | Error::BadDescriptor
                | Error::InvalidArgument
                | Error::TooLong
                | Error::WouldBlock
                | Error::BrokenPipe
        ),
        Call::Receive => matches!(
            error,
            Error::BadAddress
                | Error::BadDescriptor
                | Error::LimitReached
                | Error::WouldBlock
                | Error::BrokenPipe
        ),
        Call::CreateSharedMemory => {
            matches!(error, Error::InvalidArgument | Error::LimitReached | Error::OutOfMemory)
        }
        Call::MapSharedMemory => matches!(
            error,
            Error::BadDescriptor
                | Error::InvalidArgument
                | Error::LimitReached
                | Error::OutOfMemory
        ),
        Call::UnmapSharedMemory => matches!(error, Error::InvalidArgument),
        Call::OpenDisplay => {
            matches!(error, Error::BadAddress | Error::Busy | Error::LimitReached)
        }
        Call::ReadInput => matches!(error, Error::BadAddress | Error::BadDescriptor),
        Call::CreateTerminal => {
            matches!(error, Error::BadAddress | Error::InvalidArgument | Error::LimitReached)
        }
        Call::ResizeTerminal => matches!(error, Error::BadDescriptor | Error::InvalidArgument),
        Call::SetAccess => is_possible_for_path(error) || matches!(error, Error::InvalidArgument),
        Call::Random => matches!(error, Error::BadAddress | Error::TooLong),
        _ => false,
    }
}
