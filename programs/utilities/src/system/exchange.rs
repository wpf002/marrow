//! The commands that carry bytes over TCP connections.

use super::network::seconds;
use crate::context::{Context, FAILURE};
use crate::numbers::parse_number;
use crate::options::Options;
use abi::limits::{BACKLOG, TRANSFER_BYTES};
use abi::{Error, ExitStatus, RawStartRequest, SocketAddress};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use core::time::Duration;
use user::network::{Connection, Listener, parse_address, parse_port, resolve};
use user::output::OutputFailed;
use user::process::{Command, WaitLimit, wait, wait_any};
use user::streams::{Stream, standard};
use user::system::clock;

const OPENING_TIME: Duration = Duration::from_secs(30);
const COMMAND_DIRECTORY: &str = "/bin/";
const COPIER: &str = "/bin/cat";
/// Commands of `serve` that run at one time.
const PLACES: usize = 8;
/// How often `serve` looks for commands that have ended while it waits for a connection.
const COLLECTING_INTERVAL: Duration = Duration::from_secs(1);

pub fn connect(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let (host, port) = (options.operands[0], options.operands[1]);
    let Some(limit) = seconds(context, options, 'w', OPENING_TIME) else { return Ok(()) };
    let Some(port) = parse_port(port) else {
        context.fail_use(format_args!("{port}: not a port"));
        return Ok(());
    };
    match open(host, port, limit) {
        Ok(connection) => exchange(context, host, &connection, !options.has('r')),
        Err(error) => context.fail(host, error),
    }
    Ok(())
}

/// Tries each address of the host, all within the limit. One that is silent leaves the others
/// their share of the time.
fn open(host: &str, port: u16, limit: Duration) -> Result<Connection, Error> {
    let start = clock();
    let rest = || limit.saturating_sub(clock().saturating_sub(start));
    let found = resolve(host, WaitLimit::AtMost(rest()))?;
    let mut result = Err(Error::NoSuchName);
    for (&address, left) in found.all().iter().zip((1..=found.all().len() as u32).rev()) {
        result =
            Connection::open(SocketAddress::new(address, port), WaitLimit::AtMost(rest() / left));
        if result.is_ok() {
            break;
        }
    }
    result
}

/// Sends the input, if `sends`, and prints what arrives, until both have ended.
///
/// A process can't wait for two things at once, so another one prints.
fn exchange(context: &mut Context, peer: &str, connection: &Connection, sends: bool) {
    let arriving = connection.stream().descriptor() as u32;
    let output = Stream::Output as u32;
    let printer = Command::new(COPIER, COPIER)
        .streams([arriving, output, RawStartRequest::NO_DESCRIPTOR])
        .start();
    let printer = match printer {
        Ok(printer) => printer,
        Err(error) => return context.fail(COPIER, error),
    };
    let sent = if sends { send_input(context, connection) } else { Ok(()) };
    let sent = sent.and_then(|()| connection.shut_down());
    let printed = wait(printer);
    if let Err(error) = sent {
        return context.fail(peer, error);
    }
    if printed != Ok(ExitStatus::Exited(0)) {
        // A connection that broke says so to every reader. Otherwise nobody takes the output.
        match connection.stream().read(&mut [0]) {
            Err(error) => context.fail(peer, error),
            Ok(_) => context.status = FAILURE,
        }
    }
}

/// Fails if the connection does. What is wrong with the input is only reported.
fn send_input(context: &mut Context, connection: &Connection) -> Result<(), Error> {
    let Some(input) = standard(Stream::Input) else { return Ok(()) };
    let mut buffer = vec![0; TRANSFER_BYTES];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => connection.stream().write_all(&buffer[..count])?,
            Err(error) => {
                context.fail("standard input", error);
                return Ok(());
            }
        }
    }
}

pub fn serve(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let Some((&port, command)) = options.operands.split_first() else { return Ok(()) };
    let Some(number) = parse_port(port) else {
        context.fail_use(format_args!("{port}: not a port"));
        return Ok(());
    };
    let address = options.value('a').unwrap_or("0.0.0.0");
    let Some(address) = parse_address(address) else {
        context.fail_use(format_args!("-a: not an address: {address}"));
        return Ok(());
    };
    let count = options.value('n').map(|text| parse_number(text).filter(|&count| count > 0));
    if count == Some(None) {
        context.fail_use("-n: not a number from 1 on");
        return Ok(());
    }
    let listener = match Listener::open(SocketAddress::new(address, number), BACKLOG) {
        Ok(listener) => listener,
        Err(error) => {
            context.fail(port, error);
            return Ok(());
        }
    };
    if command.is_empty() {
        match listener.accept() {
            Ok((connection, _)) => {
                drop(listener);
                exchange(context, port, &connection, true);
            }
            Err(error) => context.fail(port, error),
        }
        return Ok(());
    }
    let path = path_of(command[0]);
    let command = Command::new(&path, command[0]).arguments(&command[1..]);
    if let Err(error) = serve_all(context, &listener, &command, count.flatten()) {
        context.fail(port, error);
    }
    Ok(())
}

/// Where the program of a command is, as the shell finds it.
fn path_of(name: &str) -> String {
    if name.contains('/') { name.into() } else { format!("{COMMAND_DIRECTORY}{name}") }
}

fn serve_all(
    context: &mut Context,
    listener: &Listener,
    command: &Command,
    count: Option<u64>,
) -> Result<(), Error> {
    let mut running = 0;
    let mut accepted = 0;
    while count.is_none_or(|count| accepted < count) {
        while running > 0 {
            let limit = if running == PLACES {
                WaitLimit::Forever
            } else {
                WaitLimit::AtMost(Duration::ZERO)
            };
            if wait_any(limit)?.is_none() {
                break;
            }
            running -= 1;
        }
        let limit =
            if running == 0 { WaitLimit::Forever } else { WaitLimit::AtMost(COLLECTING_INTERVAL) };
        listener.set_timeout(limit)?;
        let connection = match listener.accept() {
            Ok((connection, _)) => connection,
            Err(Error::TimedOut) => continue,
            Err(error) => return Err(error),
        };
        accepted += 1;
        let descriptor = connection.stream().descriptor() as u32;
        match command.streams([descriptor, descriptor, Stream::Error as u32]).start() {
            Ok(_) => running += 1,
            Err(error) => context.fail("the command", error),
        }
    }
    for _ in 0..running {
        wait_any(WaitLimit::Forever)?;
    }
    Ok(())
}
