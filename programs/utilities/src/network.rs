//! What the commands for the network read and show.

use abi::{LeaseState, NAME_SERVERS, NetworkMode, RawNetworkConfiguration, RawNetworkStatus};
use core::fmt;
use core::time::Duration;
use user::network::{Dotted, parse_address, parse_network};

/// Reads the operands of `network`. The error is what is wrong and why.
pub fn parse_configuration<'a>(
    operands: &[&'a str],
) -> Result<RawNetworkConfiguration, (&'a str, &'static str)> {
    let mut configuration = RawNetworkConfiguration::default();
    let (mode, rest) = match operands {
        ["off"] => (NetworkMode::Off, &[][..]),
        ["dhcp"] => (NetworkMode::Dhcp, &[][..]),
        ["static", network, rest @ ..] => {
            (configuration.address, configuration.prefix_length) =
                parse_network(network).ok_or((*network, "not an address with a length"))?;
            (NetworkMode::Static, rest)
        }
        ["static"] => return Err(("static", "the address is missing")),
        ["off" | "dhcp", more, ..] => return Err((*more, "not expected here")),
        [other, ..] => return Err((*other, "not off, dhcp or static")),
        [] => return Err(("network", "nothing to set")),
    };
    configuration.mode = mode as u32;
    let address = |text: &&'a str| parse_address(text).ok_or((*text, "not an address"));
    if let Some((gateway, servers)) = rest.split_first() {
        configuration.gateway = address(gateway)?;
        if let Some(server) = servers.get(NAME_SERVERS) {
            return Err((*server, "too many name servers"));
        }
        for (place, server) in configuration.name_servers.iter_mut().zip(servers) {
            *place = address(server)?;
        }
    }
    Ok(configuration)
}

/// Shows one fact a line.
pub struct Report(pub RawNetworkStatus);

impl fmt::Display for Report {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let status = &self.0;
        let configuration = &status.configuration;
        if status.has_card == 0 {
            writeln!(formatter, "Card:         none")?;
        } else {
            let [a, b, c, d, e, f, ..] = status.hardware_address;
            writeln!(formatter, "Card:         {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}")?;
            let link = if status.is_link_up == 0 { "down" } else { "up" };
            writeln!(formatter, "Link:         {link}")?;
        }
        if configuration.address == [0; 4] {
            writeln!(formatter, "Address:      none")?;
        } else {
            let (address, length) = (Dotted(configuration.address), configuration.prefix_length);
            writeln!(formatter, "Address:      {address}/{length}")?;
        }
        if configuration.gateway != [0; 4] {
            writeln!(formatter, "Gateway:      {}", Dotted(configuration.gateway))?;
        }
        let servers = configuration.name_servers.into_iter().filter(|server| *server != [0; 4]);
        for server in servers {
            writeln!(formatter, "Name server:  {}", Dotted(server))?;
        }
        self.write_lease(formatter)?;
        let RawNetworkStatus { frames_sent, frames_received, dropped, .. } = status;
        writeln!(
            formatter,
            "Frames:       {frames_sent} sent, {frames_received} received, {dropped} dropped"
        )?;
        let RawNetworkStatus { connections, half_open, listeners, datagram_sockets, .. } = status;
        writeln!(formatter, "Connections:  {connections}, {half_open} half open")?;
        writeln!(formatter, "Sockets:      {listeners} listening, {datagram_sockets} for datagrams")
    }
}

impl Report {
    fn write_lease(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match NetworkMode::from_number(self.0.configuration.mode) {
            Some(NetworkMode::Off) => "off",
            Some(NetworkMode::Static) => "static",
            Some(NetworkMode::Dhcp) => "DHCP",
            None => "unknown",
        };
        write!(formatter, "Mode:         {mode}")?;
        let state = LeaseState::from_number(self.0.lease_state);
        if let Some(state) = state.filter(|state| *state != LeaseState::Idle) {
            write!(formatter, ", {}", describe_lease(state))?;
        }
        if self.0.lease_seconds != u64::MAX {
            write!(formatter, ", {} seconds left", self.0.lease_seconds)?;
        }
        writeln!(formatter)
    }
}

fn describe_lease(state: LeaseState) -> &'static str {
    match state {
        LeaseState::Idle => "idle",
        LeaseState::Discovering => "looking for a server",
        LeaseState::Requesting => "asking for an address",
        LeaseState::Checking => "checking the address",
        LeaseState::Bound => "bound",
        LeaseState::Renewing => "renewing",
        LeaseState::Rebinding => "asking any server for more time",
        LeaseState::Confirming => "confirming the address",
    }
}

/// Shows a time in milliseconds with one decimal.
pub struct Milliseconds(pub Duration);

impl fmt::Display for Milliseconds {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MICROSECONDS_IN_TENTH: u128 = 100;
        let tenths = self.0.as_micros().div_ceil(MICROSECONDS_IN_TENTH);
        write!(formatter, "{}.{} ms", tenths / 10, tenths % 10)
    }
}

/// What `ping` says at the end.
#[derive(Default)]
pub struct Summary {
    pub sent: u64,
    received: u64,
    shortest: Duration,
    longest: Duration,
}

impl Summary {
    pub fn add_answer(&mut self, time: Duration) {
        self.shortest = if self.received == 0 { time } else { self.shortest.min(time) };
        self.longest = self.longest.max(time);
        self.received += 1;
    }

    pub fn has_answers(&self) -> bool {
        self.received > 0
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} sent, {} received", self.sent, self.received)?;
        if self.has_answers() {
            let (shortest, longest) = (Milliseconds(self.shortest), Milliseconds(self.longest));
            write!(formatter, ", {shortest} to {longest}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configurations_are_read() {
        let text = ["static", "10.0.2.9/24", "10.0.2.2", "1.1.1.1", "2.2.2.2", "3.3.3.3"];
        let expected = RawNetworkConfiguration {
            mode: NetworkMode::Static as u32,
            prefix_length: 24,
            address: [10, 0, 2, 9],
            gateway: [10, 0, 2, 2],
            name_servers: [[1; 4], [2; 4], [3; 4]],
        };
        assert_eq!(parse_configuration(&text), Ok(expected));
        let without = parse_configuration(&text[..2]).unwrap();
        assert_eq!((without.gateway, without.name_servers), ([0; 4], [[0; 4]; 3]));
        assert_eq!(parse_configuration(&["off"]), Ok(RawNetworkConfiguration::default()));
        assert_eq!(parse_configuration(&["dhcp"]).unwrap().mode, NetworkMode::Dhcp as u32);
        for (operands, wrong) in [
            (&["on"][..], "on"),
            (&["off", "now"], "now"),
            (&["static"], "static"),
            (&["static", "10.0.2.9"], "10.0.2.9"),
            (&["static", "10.0.2.9/24", "x"], "x"),
            (&["static", "10.0.2.9/24", "1.1.1.1", "y"], "y"),
            (&["static", "1.1.1.1/8", "1.1.1.1", "a", "b", "c", "4"], "4"),
        ] {
            assert_eq!(parse_configuration(operands).unwrap_err().0, wrong);
        }
    }

    #[test]
    fn a_report_leaves_out_what_there_is_none_of() {
        let mut status = RawNetworkStatus { lease_seconds: u64::MAX, ..Default::default() };
        status.configuration.mode = NetworkMode::Dhcp as u32;
        assert_eq!(
            Report(status).to_string(),
            "Card:         none\nAddress:      none\nMode:         DHCP\n\
             Frames:       0 sent, 0 received, 0 dropped\nConnections:  0, 0 half open\n\
             Sockets:      0 listening, 0 for datagrams\n"
        );
        status.has_card = 1;
        status.hardware_address = [0x52, 0x54, 0, 1, 2, 0xff, 0, 0];
        status.is_link_up = 1;
        status.lease_state = LeaseState::Bound as u32;
        status.lease_seconds = 60;
        status.configuration.address = [10, 0, 2, 15];
        status.configuration.prefix_length = 24;
        status.configuration.gateway = [10, 0, 2, 2];
        status.configuration.name_servers[0] = [10, 0, 2, 3];
        let text = Report(status).to_string();
        assert!(text.starts_with(
            "Card:         52:54:00:01:02:ff\nLink:         up\nAddress:      10.0.2.15/24\n\
             Gateway:      10.0.2.2\nName server:  10.0.2.3\n\
             Mode:         DHCP, bound, 60 seconds left\n"
        ));
    }

    #[test]
    fn a_summary_has_the_shortest_and_the_longest_time() {
        let mut summary = Summary { sent: 4, ..Summary::default() };
        assert_eq!(summary.to_string(), "4 sent, 0 received");
        for microseconds in [450, 1200, 301] {
            summary.add_answer(Duration::from_micros(microseconds));
        }
        assert_eq!(summary.to_string(), "4 sent, 3 received, 0.4 ms to 1.2 ms");
    }
}
