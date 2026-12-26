//! The commands that show and set the network and ask other machines.

use crate::context::Context;
use crate::network::{Milliseconds, Report, Summary, parse_configuration};
use crate::numbers::{parse_number, parse_seconds};
use crate::options::Options;
use abi::{Address, DatagramKind, Error, SocketAddress};
use core::time::Duration;
use user::message::describe;
use user::network::{Datagram, Dotted, configure, resolve, status};
use user::output::OutputFailed;
use user::print;
use user::process::WaitLimit;
use user::system::{clock, sleep};

const REQUESTS: u64 = 4;
const SECOND: Duration = Duration::from_secs(1);
/// What a request carries. The header of ICMP comes before it.
const DATA: [u8; 56] = *b"MarrowOS asks whether you are there and how far you are.";
const HEADER_BYTES: usize = 8;

pub fn network(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    if options.operands.is_empty() {
        match status() {
            Ok(status) => print!(context.output, "{}", Report(status))?,
            Err(error) => context.fail("the status", error),
        }
        return Ok(());
    }
    match parse_configuration(options.operands) {
        Ok(configuration) => {
            if let Err(error) = configure(&configuration) {
                context.fail_without_rights(options.operands[0], error);
            }
        }
        Err((subject, reason)) => context.fail_use(format_args!("{subject}: {reason}")),
    }
    Ok(())
}

pub fn lookup(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    for &name in options.operands {
        match resolve(name, WaitLimit::Forever) {
            Ok(found) => {
                for &address in found.all() {
                    print!(context.output, "{name}: {}\n", Dotted(address))?;
                }
            }
            Err(error) => context.fail(name, error),
        }
    }
    Ok(())
}

pub fn ping(context: &mut Context, options: &Options) -> Result<(), OutputFailed> {
    let count = match options.value('c').map(parse_number) {
        None => REQUESTS,
        // The number of a request has 16 bits.
        Some(Some(count)) if (1..=u16::MAX.into()).contains(&count) => count,
        Some(_) => {
            context.fail_use("-c: not a number from 1 to 65535");
            return Ok(());
        }
    };
    let Some(interval) = seconds(context, options, 'i', SECOND) else { return Ok(()) };
    let Some(patience) = seconds(context, options, 'w', SECOND) else { return Ok(()) };
    let host = options.operands[0];
    let opened = resolve(host, WaitLimit::Forever).and_then(|found| {
        let local = SocketAddress::default();
        Ok((found.first(), Datagram::open(DatagramKind::Echo, local)?))
    });
    let (address, socket) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            context.fail(host, error);
            return Ok(());
        }
    };
    let mut summary = Summary::default();
    for number in 1..=count as u16 {
        let start = clock();
        match ask(&socket, address, number, patience) {
            Ok(time) => {
                summary.add_answer(time);
                let (bytes, address) = (DATA.len() + HEADER_BYTES, Dotted(address));
                let time = Milliseconds(time);
                print!(context.output, "{bytes} bytes from {address}: number {number}, {time}\n")?;
            }
            Err(Error::NoNetwork) if number == 1 => {
                context.fail(host, Error::NoNetwork);
                return Ok(());
            }
            Err(error) => {
                print!(context.output, "no answer to number {number}: {}\n", describe(error))?;
            }
        }
        summary.sent += 1;
        context.output.flush()?;
        if u64::from(number) < count {
            sleep(interval.saturating_sub(clock().saturating_sub(start)));
        }
    }
    print!(context.output, "{summary}\n")?;
    if !summary.has_answers() {
        context.status = crate::context::FAILURE;
    }
    Ok(())
}

/// The value of an option in seconds. Reports a wrong one.
pub(super) fn seconds(
    context: &mut Context,
    options: &Options,
    letter: char,
    default: Duration,
) -> Option<Duration> {
    let Some(text) = options.value(letter) else { return Some(default) };
    let duration = parse_seconds(text);
    if duration.is_none() {
        context.fail_use(format_args!("-{letter}: not a number of seconds: {text}"));
    }
    duration
}

/// Returns how long the answer took. Skips late answers to earlier requests.
fn ask(
    socket: &Datagram,
    address: Address,
    number: u16,
    patience: Duration,
) -> Result<Duration, Error> {
    let start = clock();
    socket.send_to(&DATA, SocketAddress::new(address, number))?;
    loop {
        let rest = patience.saturating_sub(clock().saturating_sub(start));
        socket.set_timeout(WaitLimit::AtMost(rest))?;
        let mut answer = [0; DATA.len()];
        let (length, sender) = socket.receive_from(&mut answer)?;
        if sender == SocketAddress::new(address, number) && answer[..length] == DATA {
            return Ok(clock().saturating_sub(start));
        }
    }
}
