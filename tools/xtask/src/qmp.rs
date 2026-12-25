//! Client for the QEMU Machine Protocol: one JSON message per line in each direction.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::json::{self, Value};

/// Covers a loaded host. QEMU normally answers within milliseconds.
const REPLY_TIME_LIMIT: Duration = Duration::from_secs(30);

pub struct Client<W> {
    commands: W,
    messages: Receiver<io::Result<String>>,
    is_connected: bool,
}

impl<W: Write> Client<W> {
    /// Reads `replies` on its own thread, which ends when the stream closes.
    pub fn new(commands: W, replies: impl Read + Send + 'static) -> Self {
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(replies).lines() {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self { commands, messages, is_connected: false }
    }

    /// Waits for the greeting and leaves negotiation mode. Must come before any other command. Does
    /// nothing if it has already succeeded.
    pub fn connect(&mut self) -> Result<(), String> {
        if self.is_connected {
            return Ok(());
        }
        let greeting = self.receive(Instant::now() + REPLY_TIME_LIMIT)?;
        if greeting.get("QMP").is_none() {
            return Err(format!("unexpected QMP greeting: {greeting:?}"));
        }
        self.execute("{\"execute\":\"qmp_capabilities\"}")?;
        self.is_connected = true;
        Ok(())
    }

    /// Sends an NMI to the guest through its local APIC.
    pub fn inject_nmi(&mut self) -> Result<(), String> {
        self.execute("{\"execute\":\"inject-nmi\"}").map(drop)
    }

    /// Saves the display as a PPM file. QEMU answers once the file is complete.
    pub fn screendump(&mut self, path: &Path) -> Result<(), String> {
        let path = path.to_str().ok_or_else(|| format!("{} is not UTF-8", path.display()))?;
        let filename = json::quote(path);
        self.execute(&format!(
            "{{\"execute\":\"screendump\",\"arguments\":{{\"filename\":{filename}}}}}"
        ))
        .map(drop)
    }

    /// Sends a command, which is a JSON object on one line, and returns what QEMU answers.
    pub fn execute(&mut self, command: &str) -> Result<Value, String> {
        writeln!(self.commands, "{command}")
            .and_then(|()| self.commands.flush())
            .map_err(|error| format!("cannot send a QMP command: {error}"))?;
        let deadline = Instant::now() + REPLY_TIME_LIMIT;
        loop {
            // Events may arrive before the reply.
            let message = self.receive(deadline)?;
            if let Some(answer) = message.get("return") {
                return Ok(answer.clone());
            }
            if let Some(error) = message.get("error") {
                let description = error.get("desc").and_then(Value::as_str);
                return Err(format!(
                    "QMP command {command} failed: {}",
                    description.unwrap_or("no description")
                ));
            }
        }
    }

    fn receive(&self, deadline: Instant) -> Result<Value, String> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match self.messages.recv_timeout(remaining) {
            Ok(Ok(line)) => json::parse(&line),
            Ok(Err(error)) => Err(format!("cannot read from QMP: {error}")),
            Err(RecvTimeoutError::Timeout) => Err("QEMU did not answer over QMP".to_owned()),
            Err(RecvTimeoutError::Disconnected) => Err("QEMU closed the QMP connection".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREETING: &str = "{\"QMP\": {\"version\": {}, \"capabilities\": []}}\n";

    fn client(replies: &str) -> Client<Vec<u8>> {
        Client::new(Vec::new(), io::Cursor::new(replies.to_owned()))
    }

    #[test]
    fn sends_commands_and_skips_events() {
        let mut client = client(&format!(
            "{GREETING}{{\"return\": {{}}}}\n{{\"event\": \"RESUME\"}}\n{{\"return\": {{}}}}\n"
        ));
        client.connect().unwrap();
        client.connect().unwrap();
        client.screendump(Path::new("/a \"b\"/screen.ppm")).unwrap();
        assert_eq!(
            String::from_utf8(client.commands).unwrap(),
            "{\"execute\":\"qmp_capabilities\"}\n\
             {\"execute\":\"screendump\",\"arguments\":{\"filename\":\"/a \\\"b\\\"/screen.ppm\"}}\n"
        );
    }

    #[test]
    fn error_replies_carry_the_description() {
        let mut client = client(&format!(
            "{GREETING}{{\"error\": {{\"class\": \"GenericError\", \"desc\": \"no such\"}}}}\n"
        ));
        assert!(client.connect().unwrap_err().ends_with("failed: no such"));
    }

    #[test]
    fn a_closed_connection_and_a_wrong_greeting_are_errors() {
        assert_eq!(client("").connect().unwrap_err(), "QEMU closed the QMP connection");
        let error = client("{\"return\": {}}\n").connect().unwrap_err();
        assert!(error.starts_with("unexpected QMP greeting"));
    }
}
