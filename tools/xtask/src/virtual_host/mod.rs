//! A machine at the other end of the guest's cable, on a network of its own: 10.0.3.1 with servers
//! for DHCP and DNS written by hand. For TCP, ICMP and ARP it runs the same code as the guest. The
//! cases with QEMU's own network test the guest against somebody else's.

pub mod attacker;
mod frames;
pub mod services;

use std::net::TcpStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use abi::{DatagramKind, Error, NetworkMode, RawNetworkConfiguration, SYSTEM_USER, SocketAddress};
use netstack::{ConnectionId, LARGEST_FRAME, ListenerId, Stack, Step};
use random::Random;

use crate::network_peer::{NetworkPeer, read_frame};
use attacker::Attacker;
use frames::{HARDWARE_BROADCAST, HardwareAddress, Way};
use services::Services;

pub const HOST: [u8; 4] = [10, 0, 3, 1];
pub const GUEST: [u8; 4] = [10, 0, 3, 20];
const HOST_HARDWARE: HardwareAddress = [6, 0, 0, 0, 0, 1];
const PREFIX_LENGTH: u32 = 24;
/// The longest wait for the guest in any step.
const TIME_LIMIT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(1);
const CLOSED_PORT: u16 = 9;
/// Frames of a flood in each step of the pump.
const FLOOD_BURST: usize = 100;
/// The most that one step of a connection moves.
const PART_BYTES: usize = 16 * 1024;

pub struct State {
    stack: Stack,
    pub services: Services,
    pub attacker: Option<Attacker>,
    /// How many of a thousand frames get lost in each direction.
    pub lost_thousandths: u64,
    pub lost_count: u32,
    /// Whether the guest gets datagrams for a closed port as fast as it takes them.
    pub is_flooding: bool,
    pub flood_count: u64,
    /// Frames that go to the guest besides those of the stack.
    extra: Vec<Vec<u8>>,
    guest_hardware: HardwareAddress,
    random: Random,
    /// Why the cable carries nothing any more.
    failure: Option<String>,
    is_over: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    start: Instant,
}

/// The machine runs in a thread until this is dropped.
pub struct VirtualHost {
    shared: Arc<Shared>,
    pump: Option<JoinHandle<()>>,
}

impl State {
    fn new() -> Result<Self, Error> {
        // The numbers needn't be secret, and the same ones each time make failures repeatable.
        let mut stack = Stack::new([7; 32]);
        stack.attach_card(HOST_HARDWARE);
        stack.set_link(true, Duration::ZERO);
        let configuration = RawNetworkConfiguration {
            mode: NetworkMode::Static as u32,
            prefix_length: PREFIX_LENGTH,
            address: HOST,
            ..Default::default()
        };
        stack.configure(&configuration, Duration::ZERO)?;
        Ok(Self {
            stack,
            services: Services::new(),
            attacker: None,
            lost_thousandths: 0,
            lost_count: 0,
            is_flooding: false,
            flood_count: 0,
            extra: Vec::new(),
            guest_hardware: HARDWARE_BROADCAST,
            random: Random::new(0x1234_5678_9abc),
            failure: None,
            is_over: false,
        })
    }

    /// Those of the stack, without the ones of the services.
    pub fn frames_sent(&self) -> u64 {
        self.stack.status(Duration::ZERO).frames_sent
    }

    fn way(&self) -> Way {
        Way { to: self.guest_hardware, from: HOST_HARDWARE }
    }

    fn is_lost(&mut self) -> bool {
        let is_lost = self.random.below(1000) < self.lost_thousandths;
        self.lost_count += u32::from(is_lost);
        is_lost
    }

    fn receive(&mut self, frame: &[u8], now: Duration) {
        if self.is_lost() {
            return;
        }
        if let Some(hardware) = frame.get(6..12) {
            self.guest_hardware.copy_from_slice(hardware);
        }
        let way = self.way();
        if let Some(datagram) = frames::read_udp(frame)
            && let Some(answer) = self.services.answer(way, &datagram)
        {
            if let Some(attacker) = &mut self.attacker {
                self.extra.extend(attacker.before_answer(way, &datagram));
            }
            self.extra.push(answer);
        } else {
            self.stack.receive_frame(frame, now);
        }
    }

    /// All that goes to the guest now.
    fn take_outgoing(&mut self, now: Duration) -> Vec<Vec<u8>> {
        let mut outgoing = std::mem::take(&mut self.extra);
        let mut frame = [0; LARGEST_FRAME];
        while let Some(length) = self.stack.next_frame(now, &mut frame) {
            let frame = &frame[..length];
            let way = self.way();
            if let Some(attacker) = &mut self.attacker {
                outgoing.extend(attacker.before_frame(way, frame));
            }
            outgoing.push(frame.to_vec());
        }
        if self.is_flooding {
            let to_nobody =
                frames::udp(self.way(), (HOST, CLOSED_PORT), (GUEST, CLOSED_PORT), b"x");
            outgoing.extend(std::iter::repeat_n(to_nobody, FLOOD_BURST));
            self.flood_count += FLOOD_BURST as u64;
        }
        outgoing.retain(|_| !self.is_lost());
        outgoing
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no other thread panics with the state")
    }

    /// Passes frames in both directions until the case is over or the cable breaks.
    fn pump(&self, peer: &mut NetworkPeer, arriving: &Receiver<Vec<u8>>) -> Result<(), String> {
        loop {
            let first = match arriving.recv_timeout(POLL_INTERVAL) {
                Ok(frame) => Some(frame),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Err("the guest has gone".to_owned()),
            };
            let outgoing = {
                let mut state = self.state();
                if state.is_over {
                    return Ok(());
                }
                let now = self.start.elapsed();
                first.into_iter().chain(arriving.try_iter()).for_each(|frame| {
                    state.receive(&frame, now);
                });
                state.take_outgoing(now)
            };
            self.changed.notify_all();
            if !outgoing.is_empty() {
                peer.send(&outgoing)?;
            }
        }
    }

    fn run(&self, mut peer: NetworkPeer) {
        let result = peer.stream().and_then(|cable| {
            let (sender, arriving) = channel();
            let mut incoming = cable.try_clone().map_err(|error| error.to_string())?;
            let reader = thread::spawn(move || {
                while let Ok(frame) = read_frame(&mut incoming)
                    && sender.send(frame).is_ok()
                {}
            });
            let result = self.pump(&mut peer, &arriving);
            end(&cable, reader);
            result
        });
        self.state().failure = result.err();
        self.changed.notify_all();
    }
}

/// Ends the thread that reads from the cable.
fn end(cable: &TcpStream, reader: JoinHandle<()>) {
    // An error means that QEMU has closed it already.
    let is_closed = cable.shutdown(std::net::Shutdown::Both).is_err();
    if reader.join().is_err() {
        eprintln!("the reader of the cable panicked, closed by QEMU: {is_closed}");
    }
}

impl VirtualHost {
    /// Begins once QEMU connects to the peer.
    pub fn start(peer: NetworkPeer) -> Result<Self, String> {
        let state = State::new().map_err(|error| format!("no virtual host: {error:?}"))?;
        let shared =
            Shared { state: Mutex::new(state), changed: Condvar::new(), start: Instant::now() };
        let shared = Arc::new(shared);
        let pump = thread::spawn({
            let shared = Arc::clone(&shared);
            move || shared.run(peer)
        });
        Ok(Self { shared, pump: Some(pump) })
    }

    /// Looks at the machine or changes how it behaves.
    pub fn with<T>(&self, action: impl FnOnce(&mut State) -> T) -> T {
        action(&mut self.shared.state())
    }

    /// Tries again after every change until there is a result.
    fn wait<T>(
        &self,
        what: &str,
        mut attempt: impl FnMut(&mut Stack, Duration) -> Result<Option<T>, Error>,
    ) -> Result<T, String> {
        let start = Instant::now();
        let mut state = self.shared.state();
        loop {
            if let Some(failure) = &state.failure {
                return Err(format!("{what}: {failure}"));
            }
            let result = attempt(&mut state.stack, self.shared.start.elapsed());
            if let Some(result) = result.map_err(|error| format!("{what}: {error:?}"))? {
                return Ok(result);
            }
            if start.elapsed() > TIME_LIMIT {
                return Err(format!("{what}: not done after {} s", TIME_LIMIT.as_secs()));
            }
            (state, _) = self
                .shared
                .changed
                .wait_timeout(state, POLL_INTERVAL)
                .expect("no other thread panics with the state");
        }
    }

    pub fn wait_until(
        &self,
        what: &str,
        mut is_done: impl FnMut(&State) -> bool,
    ) -> Result<(), String> {
        let start = Instant::now();
        while !self.with(|state| is_done(state)) {
            if start.elapsed() > TIME_LIMIT {
                return Err(format!("{what}: not done after {} s", TIME_LIMIT.as_secs()));
            }
            thread::sleep(POLL_INTERVAL);
        }
        Ok(())
    }

    pub fn listen(&self, port: u16) -> Result<ListenerId, String> {
        const BACKLOG: usize = 16;
        self.with(|state| {
            state.stack.listen(SYSTEM_USER, SocketAddress::new([0; 4], port), BACKLOG)
        })
        .map_err(|error| format!("cannot listen: {error:?}"))
    }

    pub fn close_listener(&self, listener: ListenerId) {
        let now = self.shared.start.elapsed();
        self.with(|state| state.stack.close_listener(listener, now));
    }

    pub fn accept(&self, listener: ListenerId) -> Result<ConnectionId, String> {
        self.wait("accept", |stack, _| Ok(stack.accept(listener).map(|(connection, _)| connection)))
    }

    /// Tries again while the guest refuses, because its program may not listen yet.
    pub fn connect(&self, port: u16) -> Result<ConnectionId, String> {
        let peer = SocketAddress::new(GUEST, port);
        let mut connection = None;
        self.wait("connect", |stack, now| {
            let id = match connection {
                Some(id) => id,
                None => *connection.insert(stack.connect(SYSTEM_USER, peer, now)?),
            };
            match stack.is_open(id) {
                Ok(is_open) => Ok(is_open.then_some(id)),
                Err(Error::ConnectionRefused) => {
                    stack.close_connection(id, now);
                    connection = None;
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
    }

    /// Sends the data and ends that direction, and returns all that the guest sends until it ends
    /// its own. Then closes the connection.
    pub fn exchange(&self, connection: ConnectionId, data: &[u8]) -> Result<Vec<u8>, String> {
        let mut received = Vec::new();
        let mut sent = 0;
        let mut is_shut_down = false;
        let mut last_progress = (0, 0);
        loop {
            // The time limit is one for a pause, not for the whole transfer.
            let is_done = self.wait("exchange", |stack, now| {
                while sent < data.len() {
                    let rest = &data[sent..];
                    let copy = |room: &mut [u8]| {
                        room.copy_from_slice(&rest[..room.len()]);
                        Ok(())
                    };
                    let Step::Moved(count) =
                        stack.write(connection, rest.len().min(PART_BYTES), now, copy)?
                    else {
                        break;
                    };
                    sent += count;
                }
                if sent == data.len() && !is_shut_down {
                    stack.shut_down(connection, now)?;
                    is_shut_down = true;
                }
                let keep = |bytes: &[u8]| {
                    received.extend_from_slice(bytes);
                    Ok(())
                };
                let step = stack.read(connection, PART_BYTES, now, keep)?;
                let is_done = step == Step::Ended && is_shut_down;
                let progress = (sent, received.len());
                let has_moved = std::mem::replace(&mut last_progress, progress) != progress;
                Ok((is_done || has_moved).then_some(is_done))
            })?;
            if is_done {
                self.close(connection);
                return Ok(received);
            }
        }
    }

    /// Sends something, waits for the echo and closes the connection without reading it, which resets
    /// it.
    pub fn abort(&self, connection: ConnectionId) -> Result<(), String> {
        const DATA: &[u8] = b"unread";
        self.wait("write", |stack, now| {
            let copy = |room: &mut [u8]| {
                room.copy_from_slice(DATA);
                Ok(())
            };
            stack.write(connection, DATA.len(), now, copy).map(|_| Some(()))
        })?;
        self.wait("abort", |stack, _| Ok(stack.is_readable(connection).then_some(())))?;
        self.close(connection);
        Ok(())
    }

    pub fn close(&self, connection: ConnectionId) {
        let now = self.shared.start.elapsed();
        self.with(|state| state.stack.close_connection(connection, now));
    }

    /// Asks the guest for an echo of so many bytes.
    pub fn ping(&self, byte_count: usize) -> Result<(), String> {
        const NUMBER: u16 = 3;
        let peer = SocketAddress::new(GUEST, NUMBER);
        let data: Vec<u8> = (0..byte_count).map(|place| (place * 7) as u8).collect();
        let socket = self
            .with(|state| state.stack.open_datagram(DatagramKind::Echo, SocketAddress::default()))
            .map_err(|error| format!("no socket: {error:?}"))?;
        self.wait("send an echo request", |stack, now| {
            let copy = |room: &mut [u8]| {
                room.copy_from_slice(&data);
                Ok(())
            };
            Ok(stack.send_to(socket, peer, data.len(), now, copy)?.then_some(()))
        })?;
        let mut answer = Vec::new();
        let (_, sender) = self.wait("receive an echo", |stack, _| {
            stack.receive_from(socket, LARGEST_FRAME, |bytes| {
                answer = bytes.to_vec();
                Ok(())
            })
        })?;
        self.with(|state| state.stack.close_datagram(socket));
        if (sender, &answer) == (peer, &data) {
            Ok(())
        } else {
            Err(format!("another echo of {} bytes from {sender:?}", answer.len()))
        }
    }

    /// Sends random and damaged frames to the guest.
    pub fn send_garbage(&self, count: usize) {
        self.with(|state| {
            let way = state.way();
            let garbage = state.attacker.get_or_insert_with(Attacker::new).garbage(way, count);
            state.extra.extend(garbage);
        });
    }
}

impl Drop for VirtualHost {
    fn drop(&mut self) {
        self.with(|state| state.is_over = true);
        if let Some(pump) = self.pump.take()
            && pump.join().is_err()
        {
            eprintln!("the virtual host panicked");
        }
    }
}
