//! Client for the QEMU Machine Protocol: one JSON message per line in each direction.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::json::{self, Value};

/// Covers a loaded host. QEMU normally answers within milliseconds.
const REPLY_TIME_LIMIT: Duration = Duration::from_secs(30);

/// Turning the wheel by one step is a button for QEMU.
#[derive(Clone, Copy, Debug)]
pub enum MouseButton {
    Left,
    WheelUp,
    WheelDown,
}

impl MouseButton {
    const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::WheelUp => "wheel-up",
            Self::WheelDown => "wheel-down",
        }
    }
}

pub struct Client<W> {
    commands: W,
    messages: Receiver<io::Result<String>>,
    /// Those that arrived while something else was awaited, oldest first.
    events: VecDeque<Value>,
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
        Self { commands, messages, events: VecDeque::new(), is_connected: false }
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

    /// Halts the processor until [`Self::resume`].
    pub fn stop(&mut self) -> Result<(), String> {
        self.execute("{\"execute\":\"stop\"}").map(drop)
    }

    pub fn resume(&mut self) -> Result<(), String> {
        self.execute("{\"execute\":\"cont\"}").map(drop)
    }

    /// Whether the processor runs in ring 3. Means something only while the machine is stopped.
    pub fn is_in_user_mode(&mut self) -> Result<bool, String> {
        self.register("CPL=").map(|level| level == '3')
    }

    /// Whether the processor waits for an interrupt.
    pub fn is_halted(&mut self) -> Result<bool, String> {
        self.register("HLT=").map(|flag| flag == '1')
    }

    /// The first digit of a register, named as QEMU shows it.
    fn register(&mut self, name: &str) -> Result<char, String> {
        let answer = self.execute(
            "{\"execute\":\"human-monitor-command\",\
             \"arguments\":{\"command-line\":\"info registers\"}}",
        )?;
        let registers = answer.as_str().ok_or("QEMU shows no registers")?;
        let value = registers.split_once(name).and_then(|(_, rest)| rest.chars().next());
        value.ok_or_else(|| format!("QEMU shows no {name}"))
    }

    /// Starts the machine anew with the disks as they are, as its reset button does.
    pub fn reset(&mut self) -> Result<(), String> {
        self.set_reboot_action("reset")?;
        self.execute("{\"execute\":\"system_reset\"}")?;
        // The guest itself must not restart, because that would hide how it ended.
        self.set_reboot_action("shutdown")
    }

    fn set_reboot_action(&mut self, action: &str) -> Result<(), String> {
        self.execute(&format!(
            "{{\"execute\":\"set-action\",\"arguments\":{{\"reboot\":{}}}}}",
            json::quote(action)
        ))
        .map(drop)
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

    /// Presses and releases keys, named as in QEMU's `QKeyCode`, in one step.
    pub fn send_keys(&mut self, keys: &[(&str, bool)]) -> Result<(), String> {
        let events: Vec<String> = keys
            .iter()
            .map(|(key, is_pressed)| {
                format!(
                    "{{\"type\":\"key\",\"data\":{{\"down\":{is_pressed},\
                     \"key\":{{\"type\":\"qcode\",\"data\":{}}}}}}}",
                    json::quote(key)
                )
            })
            .collect();
        self.send_input(&events)
    }

    /// Moves the mouse to the right and down.
    pub fn move_mouse(&mut self, right: i32, down: i32) -> Result<(), String> {
        let events = [("x", right), ("y", down)].map(|(axis, distance)| {
            format!("{{\"type\":\"rel\",\"data\":{{\"axis\":\"{axis}\",\"value\":{distance}}}}}")
        });
        self.send_input(&events)
    }

    pub fn press_mouse_button(
        &mut self,
        button: MouseButton,
        is_pressed: bool,
    ) -> Result<(), String> {
        let name = button.name();
        self.send_input(&[format!(
            "{{\"type\":\"btn\",\"data\":{{\"button\":\"{name}\",\"down\":{is_pressed}}}}}"
        )])
    }

    fn send_input(&mut self, events: &[String]) -> Result<(), String> {
        self.execute(&format!(
            "{{\"execute\":\"input-send-event\",\"arguments\":{{\"events\":[{}]}}}}",
            events.join(",")
        ))
        .map(drop)
    }

    /// Adds a device to the running machine. The first property must be `driver`.
    pub fn plug(&mut self, properties: &[(&str, &str)]) -> Result<(), String> {
        let properties: Vec<String> = properties
            .iter()
            .map(|(name, value)| format!("{}:{}", json::quote(name), json::quote(value)))
            .collect();
        self.execute(&format!(
            "{{\"execute\":\"device_add\",\"arguments\":{{{}}}}}",
            properties.join(",")
        ))
        .map(drop)
    }

    /// Removes a device and returns once it is gone.
    pub fn unplug(&mut self, id: &str) -> Result<(), String> {
        let quoted = json::quote(id);
        self.execute(&format!("{{\"execute\":\"device_del\",\"arguments\":{{\"id\":{quoted}}}}}"))?;
        let is_removal = |event: &Value| {
            let device = event.get("data").and_then(|data| data.get("device"));
            device.and_then(Value::as_str) == Some(id)
        };
        self.wait_for_event("DEVICE_DELETED", is_removal)
    }

    /// Pulls or plugs the cable of a network card.
    pub fn set_link(&mut self, id: &str, is_up: bool) -> Result<(), String> {
        let id = json::quote(id);
        self.execute(&format!(
            "{{\"execute\":\"set_link\",\"arguments\":{{\"name\":{id},\"up\":{is_up}}}}}"
        ))
        .map(drop)
    }

    /// Takes the first event with this name that `is_wanted` accepts, which may have arrived before.
    /// Earlier events are kept.
    pub fn wait_for_event(
        &mut self,
        name: &str,
        is_wanted: impl Fn(&Value) -> bool,
    ) -> Result<(), String> {
        let matches = |event: &Value| {
            event.get("event").and_then(Value::as_str) == Some(name) && is_wanted(event)
        };
        if let Some(index) = self.events.iter().position(matches) {
            self.events.remove(index);
            return Ok(());
        }
        let deadline = Instant::now() + REPLY_TIME_LIMIT;
        loop {
            let message = self.receive(deadline).map_err(|error| format!("{name}: {error}"))?;
            if matches(&message) {
                return Ok(());
            }
            self.events.push_back(message);
        }
    }

    /// Sends a command, which is a JSON object on one line, and returns what QEMU answers.
    pub fn execute(&mut self, command: &str) -> Result<Value, String> {
        writeln!(self.commands, "{command}")
            .and_then(|()| self.commands.flush())
            .map_err(|error| format!("cannot send a QMP command: {error}"))?;
        let deadline = Instant::now() + REPLY_TIME_LIMIT;
        loop {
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
            self.events.push_back(message);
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
    fn only_a_reset_by_the_host_restarts_the_machine() {
        let mut client = client(&"{\"return\": {}}\n".repeat(3));
        client.reset().unwrap();
        assert_eq!(
            String::from_utf8(client.commands).unwrap(),
            "{\"execute\":\"set-action\",\"arguments\":{\"reboot\":\"reset\"}}\n\
             {\"execute\":\"system_reset\"}\n\
             {\"execute\":\"set-action\",\"arguments\":{\"reboot\":\"shutdown\"}}\n"
        );
    }

    #[test]
    fn events_are_kept_until_someone_waits_for_them() {
        let deleted =
            |id| format!("{{\"event\": \"DEVICE_DELETED\", \"data\": {{\"device\": \"{id}\"}}}}\n");
        let mut client = client(&format!(
            "{GREETING}{{\"return\": {{}}}}\n{}{}{{\"return\": {{}}}}\n{{\"return\": {{}}}}\n{}",
            deleted("a"),
            deleted("b"),
            deleted("c"),
        ));
        client.connect().unwrap();
        for id in ["b", "c"] {
            client.unplug(id).unwrap();
        }
        client.wait_for_event("DEVICE_DELETED", |_| true).unwrap();
        assert!(client.wait_for_event("DEVICE_DELETED", |_| true).is_err());
    }

    #[test]
    fn keys_and_devices_become_commands() {
        let answers = "{\"return\": {}}\n".repeat(2);
        let mut client = client(&answers);
        client.send_keys(&[("a", true), ("a", false)]).unwrap();
        client.plug(&[("driver", "usb-kbd"), ("id", "k")]).unwrap();
        let sent = String::from_utf8(client.commands).unwrap();
        let lines: Vec<&str> = sent.lines().collect();
        assert!(lines.iter().all(|line| json::parse(line).is_ok()));
        assert_eq!(lines[0].matches("\"qcode\",\"data\":\"a\"").count(), 2);
        assert!(lines[1].ends_with("{\"driver\":\"usb-kbd\",\"id\":\"k\"}}"));
    }

    #[test]
    fn the_privilege_level_comes_from_the_registers() {
        let registers = |level: u8| {
            format!(
                "{{\"return\": \"CPU#0\\r\\nRIP=01 RFL=02 [-------] CPL={level} II=0\\r\\n\"}}\n"
            )
        };
        let mut client = client(&[registers(3), registers(0)].concat());
        assert_eq!(client.is_in_user_mode(), Ok(true));
        assert_eq!(client.is_in_user_mode(), Ok(false));
        assert!(self::client("{\"return\": \"\"}\n").is_in_user_mode().is_err());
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
