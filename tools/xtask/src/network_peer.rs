//! The other end of the guest's network cable: QEMU connects here and passes on whole frames.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

const TIME_LIMIT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// QEMU passes on nothing that is longer.
const LARGEST_FRAME: u32 = 1 << 16;

pub struct NetworkPeer {
    listener: TcpListener,
    port: u16,
    connection: Option<TcpStream>,
}

impl NetworkPeer {
    pub fn new() -> Result<Self, String> {
        let listen = || {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();
            Ok(Self { listener, port, connection: None })
        };
        listen().map_err(|error: io::Error| format!("cannot listen for QEMU: {error}"))
    }

    /// QEMU's description of its end.
    pub fn netdev(&self, id: &str) -> String {
        let port = self.port;
        format!("stream,id={id},server=off,addr.type=inet,addr.host=127.0.0.1,addr.port={port}")
    }

    fn connection(&mut self) -> io::Result<&mut TcpStream> {
        let connection = match self.connection.take() {
            Some(connection) => connection,
            None => self.accept()?,
        };
        Ok(self.connection.insert(connection))
    }

    fn accept(&self) -> io::Result<TcpStream> {
        let start = Instant::now();
        loop {
            match self.listener.accept() {
                Ok((connection, _)) => {
                    connection.set_nonblocking(false)?;
                    connection.set_nodelay(true)?;
                    connection.set_read_timeout(Some(TIME_LIMIT))?;
                    connection.set_write_timeout(Some(TIME_LIMIT))?;
                    return Ok(connection);
                }
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock && start.elapsed() < TIME_LIMIT =>
                {
                    thread::sleep(POLL_INTERVAL);
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// The cable itself, once QEMU has connected, for a thread that reads while another one sends.
    /// Reading from it waits without a limit.
    pub fn stream(&mut self) -> Result<TcpStream, String> {
        self.connection()
            .and_then(|connection| {
                connection.set_read_timeout(None)?;
                connection.try_clone()
            })
            .map_err(|error| format!("QEMU doesn't connect: {error}"))
    }

    /// Sends the frames in one piece, so that they reach the guest without a pause.
    pub fn send(&mut self, frames: &[Vec<u8>]) -> Result<(), String> {
        let mut bytes = Vec::new();
        for frame in frames {
            bytes.extend((frame.len() as u32).to_be_bytes());
            bytes.extend(frame);
        }
        self.connection()
            .and_then(|connection| connection.write_all(&bytes))
            .map_err(|error| format!("cannot send frames: {error}"))
    }

    pub fn receive(&mut self) -> Result<Vec<u8>, String> {
        self.connection()
            .and_then(read_frame)
            .map_err(|error| format!("cannot receive a frame: {error}"))
    }
}

pub fn read_frame(connection: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    connection.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length);
    if length > LARGEST_FRAME {
        return Err(io::Error::other(format!("a frame has {length} bytes")));
    }
    let mut frame = vec![0; length as usize];
    connection.read_exact(&mut frame)?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_pass_whole_in_both_directions() {
        let mut peer = NetworkPeer::new().unwrap();
        let mut guest = TcpStream::connect((Ipv4Addr::LOCALHOST, peer.port)).unwrap();
        peer.send(&[vec![1, 2, 3], Vec::new(), vec![4]]).unwrap();
        assert_eq!(read_frame(&mut guest).unwrap(), [1, 2, 3]);
        assert_eq!(read_frame(&mut guest).unwrap(), []);
        assert_eq!(read_frame(&mut guest).unwrap(), [4]);
        guest.write_all(&[0, 0, 0, 2, 8, 9, 0xff, 0, 0, 0]).unwrap();
        assert_eq!(peer.receive().unwrap(), [8, 9]);
        assert!(peer.receive().is_err());
    }
}
