//! Hostile arguments for the calls of the network.

use super::{ANY, AT_ONCE, OWN_ADDRESS, at, counts, listen, name_server, pair, udp};
use crate::calls::{BAD_ADDRESSES, Hole};
use abi::layout::{IMAGE_START, PAGE_SIZE};
use abi::limits::{DATAGRAM_BYTES, HOST_NAME_BYTES, RESOLVED_ADDRESSES};
use abi::{
    Address, Call, DatagramKind, Error, OpenFlags, RawNetworkConfiguration, RawNetworkStatus,
    RawSocketAddresses, SocketAddress,
};
use alloc::vec;
use user::files::File;
use user::network::{Connection, Datagram, Listener, configure};
use user::process::Pipe;
use user::system;
use usertests::processes::FILE;

/// Makes a call that must fail, or that touches no memory.
fn attempt<const COUNT: usize>(which: Call, arguments: [u64; COUNT]) -> Result<u64, Error> {
    // SAFETY: the kernel must refuse every bad address, and the callers pass good ones only for
    // memory that they own.
    unsafe { system::call(which, arguments) }
}

pub fn run() {
    let hole = Hole::new();
    results_need_writable_memory(&hole);
    data_must_be_readable(&hole);
    lengths_are_checked();
    socket_addresses_are_checked();
    descriptors_are_checked();
    configurations_are_checked(&hole);
    let left = counts();
    assert_eq!((left.listeners, left.datagram_sockets, left.half_open), (0, 0, 0));
}

/// A result before the end of a mapping must fit completely.
fn refuses_to_write(hole: &Hole, size: usize, write_to: impl Fn(u64) -> Result<u64, Error>) {
    let too_short = hole.address() - size as u64 + 1;
    for address in BAD_ADDRESSES.into_iter().chain([IMAGE_START, hole.address(), too_short]) {
        assert_eq!(write_to(address), Err(Error::BadAddress), "{size} bytes to {address:#x}");
    }
}

/// What arrived must still be there after all the refused calls.
fn results_need_writable_memory(hole: &Hole) {
    let (listener, address) = listen(4);
    let client = Connection::open(address, AT_ONCE);
    assert_eq!(client.map(drop), Err(Error::TimedOut), "nothing can answer that fast");
    let [client, server] = pair(&listener, address);
    let waiting = Connection::open(address, user::process::WaitLimit::Forever).expect("it opens");
    let listener_number = listener.file().descriptor();
    refuses_to_write(hole, SocketAddress::BYTES, |to| attempt(Call::Accept, [listener_number, to]));
    let (accepted, peer) = listener.accept().expect("the connection still waits");
    assert_eq!(peer.to_bits(), waiting.addresses().expect("it is open").local);
    drop((accepted, waiting));

    refuses_to_write(hole, size_of::<RawSocketAddresses>(), |to| {
        attempt(Call::SocketAddresses, [listener_number, to])
    });
    refuses_to_write(hole, size_of::<RawNetworkStatus>(), |to| attempt(Call::NetworkStatus, [to]));
    let name = b"127.0.0.1";
    refuses_to_write(hole, size_of::<[Address; RESOLVED_ADDRESSES]>(), |to| {
        attempt(Call::Resolve, [name.as_ptr() as u64, name.len() as u64, to, 0])
    });

    let (socket, own) = udp();
    let number = socket.file().descriptor();
    socket.send_to(b"kept", own).expect("there is room");
    let mut data = [0; 10];
    let mut sender = [0; SocketAddress::BYTES];
    let (data_address, sender_address) = (data.as_mut_ptr() as u64, sender.as_mut_ptr() as u64);
    refuses_to_write(hole, 100, |to| attempt(Call::ReceiveFrom, [number, to, 100, sender_address]));
    refuses_to_write(hole, SocketAddress::BYTES, |to| {
        attempt(Call::ReceiveFrom, [number, data_address, 10, to])
    });
    assert_eq!(socket.receive_from(&mut data), Ok((4, own)));
    assert_eq!(&data[..4], b"kept");

    client.stream().write_all(b"kept").expect("there is room");
    let number = server.stream().descriptor();
    refuses_to_write(hole, 100, |to| attempt(Call::Read, [number, to, 100]));
    assert_eq!(attempt(Call::Read, [number, hole.start, 6 * PAGE_SIZE]), Err(Error::BadAddress));
    assert_eq!(server.stream().read(&mut data), Ok(4));
    assert_eq!(&data[..4], b"kept");
}

fn data_must_be_readable(hole: &Hole) {
    let (listener, address) = listen(1);
    let [client, server] = pair(&listener, address);
    let (socket, own) = udp();
    let (stream, datagram) = (client.stream().descriptor(), socket.file().descriptor());
    let mut found = [Address::default(); RESOLVED_ADDRESSES];
    let found = found.as_mut_ptr() as u64;
    for address in BAD_ADDRESSES.into_iter().chain([hole.address() - 1, hole.address()]) {
        let results = [
            attempt(Call::Write, [stream, address, 100]),
            attempt(Call::SendTo, [datagram, address, 100, own.to_bits()]),
            attempt(Call::Resolve, [address, 100, found, 0]),
            attempt(Call::ConfigureNetwork, [address]),
        ];
        assert_eq!(results, [Err(Error::BadAddress); 4], "{address:#x}");
    }
    // Not even the part before the hole was sent.
    assert_eq!(attempt(Call::Write, [stream, hole.start, 6 * PAGE_SIZE]), Err(Error::BadAddress));
    for socket in [&client, &server] {
        socket.set_timeout(AT_ONCE).expect("it is open");
    }
    assert_eq!(server.stream().read(&mut [0; 10]), Err(Error::TimedOut));
    socket.set_timeout(AT_ONCE).expect("it is open");
    assert_eq!(socket.receive_from(&mut [0; 10]), Err(Error::TimedOut));
}

fn lengths_are_checked() {
    let (socket, own) = udp();
    let number = socket.file().descriptor();
    let data = vec![7; DATAGRAM_BYTES + 1];
    for length in [data.len() as u64, 1 << 32, 1 << 63, u64::MAX] {
        let sent = attempt(Call::SendTo, [number, data.as_ptr() as u64, length, own.to_bits()]);
        assert_eq!(sent, Err(Error::TooLong));
    }
    let mut buffer = vec![0; DATAGRAM_BYTES + 1];
    for length in [0, 1, DATAGRAM_BYTES] {
        socket.send_to(&data[..length], own).expect("it isn't too long");
        assert_eq!(socket.receive_from(&mut buffer), Ok((length, own)));
        assert!(buffer[..length] == data[..length]);
    }
    // The rest of a datagram is lost, not kept for the next call.
    socket.send_to(&data[..100], own).expect("it isn't too long");
    socket.send_to(b"next", own).expect("it isn't too long");
    assert_eq!(socket.receive_from(&mut buffer[..10]), Ok((10, own)));
    assert_eq!(socket.receive_from(&mut buffer), Ok((4, own)));

    let name = [b'a'; HOST_NAME_BYTES + 1];
    let mut found = [Address::default(); RESOLVED_ADDRESSES];
    let mut resolve = |name: &[u8], length: u64| {
        attempt(Call::Resolve, [name.as_ptr() as u64, length, found.as_mut_ptr() as u64, 0])
    };
    for length in [name.len() as u64, 1 << 32, u64::MAX] {
        assert_eq!(resolve(&name, length), Err(Error::TooLong));
    }
    let long_part = [b'a'; 64];
    let bad_names: [&[u8]; 7] =
        [b"", b".", b"a..b", &long_part, b"\xff\xfe", b"a\0b", b"300.1.1.1"];
    for name in bad_names {
        assert_eq!(resolve(name, name.len() as u64), Err(Error::InvalidArgument), "{name:?}");
    }
}

fn socket_addresses_are_checked() {
    let (socket, own) = udp();
    let number = socket.file().descriptor();
    for bits in [1 << 48, 1 << 63, u64::MAX] {
        let bits = bits | own.to_bits();
        let results = [
            attempt(Call::Connect, [bits, 0]),
            attempt(Call::Listen, [bits, 1]),
            attempt(Call::OpenDatagram, [DatagramKind::Udp as u64, bits]),
            attempt(Call::SendTo, [number, 0, 0, bits]),
        ];
        assert_eq!(results, [Err(Error::InvalidArgument); 4], "{bits:#x}");
    }
    for kind in [0, 3, 1 << 32 | 1, u64::MAX] {
        assert_eq!(attempt(Call::OpenDatagram, [kind, 0]), Err(Error::InvalidArgument));
    }
    let nowhere = [at(0), SocketAddress::new([0; 4], 80)];
    for peer in nowhere {
        assert_eq!(attempt(Call::Connect, [peer.to_bits(), 0]), Err(Error::InvalidArgument));
        assert_eq!(socket.send_to(b"x", peer), Err(Error::InvalidArgument));
    }
    // Addresses of other machines, without a card.
    for address in [[10, 0, 0, 1], [255; 4], [224, 0, 0, 1]] {
        let peer = SocketAddress::new(address, 80);
        assert_eq!(attempt(Call::Connect, [peer.to_bits(), 0]), Err(Error::NoNetwork));
        assert_eq!(socket.send_to(b"x", peer), Err(Error::NoNetwork));
        assert_eq!(Listener::open(peer, 1), Err(Error::AddressInUse));
        assert_eq!(Datagram::open(DatagramKind::Udp, peer), Err(Error::AddressInUse));
    }
}

/// Every call for one kind of socket refuses all other descriptors.
fn descriptors_are_checked() {
    let (listener, address) = listen(1);
    let [client, _server] = pair(&listener, address);
    let (socket, own) = udp();
    let pipe = Pipe::new().expect("a pipe is free");
    let file = File::open(FILE, OpenFlags::READ).expect("it is there");
    let connection = client.stream().descriptor();
    let (listener, datagram) = (listener.file().descriptor(), socket.file().descriptor());
    let others = [
        pipe.reader.descriptor(),
        pipe.writer.descriptor(),
        file.descriptor(),
        31,
        32,
        1 << 32 | connection,
        u64::MAX,
    ];
    let mut memory = [0_u64; 64];
    let memory = memory.as_mut_ptr() as u64;
    let refuses = |which: Call, number: u64| {
        let arguments = match which {
            Call::SendTo => [number, memory, 1, own.to_bits()],
            Call::SetTimeout => [number, 0, 0, 0],
            Call::ReceiveFrom => [number, memory, 8, memory],
            _ => [number, memory, 8, 0],
        };
        assert_eq!(attempt(which, arguments), Err(Error::BadDescriptor), "{which:?} {number}");
    };
    for number in others {
        for which in [Call::SetTimeout, Call::SocketAddresses] {
            refuses(which, number);
        }
    }
    let of_one_kind: [(&[Call], [u64; 2]); 3] = [
        (&[Call::ShutDown, Call::Read, Call::Write], [listener, datagram]),
        (&[Call::Accept], [connection, datagram]),
        (&[Call::SendTo, Call::ReceiveFrom], [connection, listener]),
    ];
    for (calls, wrong) in of_one_kind {
        for &which in calls {
            wrong.into_iter().for_each(|number| refuses(which, number));
            if !matches!(which, Call::Read | Call::Write) {
                others.into_iter().for_each(|number| refuses(which, number));
            }
        }
    }
    for number in [connection, listener, datagram] {
        assert_eq!(attempt(Call::Seek, [number, 0, 0]), Err(Error::NotSeekable));
        assert_eq!(attempt(Call::ReadLine, [number, memory, 8]), Err(Error::NotTerminal));
    }
}

fn configurations_are_checked(hole: &Hole) {
    let before = counts().configuration;
    let good = RawNetworkConfiguration {
        mode: 2,
        prefix_length: 24,
        address: OWN_ADDRESS,
        ..Default::default()
    };
    let bad = [
        RawNetworkConfiguration { mode: 3, ..good },
        RawNetworkConfiguration { mode: u32::MAX, ..good },
        RawNetworkConfiguration { mode: 0, ..good },
        RawNetworkConfiguration { mode: 1, ..good },
        RawNetworkConfiguration { prefix_length: 0, ..good },
        RawNetworkConfiguration { prefix_length: 31, ..good },
        RawNetworkConfiguration { prefix_length: u32::MAX, ..good },
        RawNetworkConfiguration { address: [0; 4], ..good },
        RawNetworkConfiguration { address: [127, 0, 0, 1], ..good },
        RawNetworkConfiguration { address: [224, 0, 0, 1], ..good },
        RawNetworkConfiguration { address: [10, 9, 0, 255], ..good },
        RawNetworkConfiguration { gateway: [10, 8, 0, 1], ..good },
        RawNetworkConfiguration { gateway: OWN_ADDRESS, ..good },
        RawNetworkConfiguration { name_servers: [[255; 4]; 3], ..good },
    ];
    for configuration in bad {
        let result = configure(&configuration);
        assert_eq!(result, Err(Error::InvalidArgument), "{configuration:?}");
    }
    let too_short = hole.address() - size_of::<RawNetworkConfiguration>() as u64 + 1;
    assert_eq!(attempt(Call::ConfigureNetwork, [too_short]), Err(Error::BadAddress));
    assert_eq!(counts().configuration, before);
    drop(name_server());
    assert_eq!(counts().configuration.address, OWN_ADDRESS);
    configure(&RawNetworkConfiguration::default()).expect("no network is a valid one");
    // Sockets with port 0 get one from the kernel again.
    drop(Listener::open(ANY, 0).expect("a backlog of nothing counts as one"));
}
