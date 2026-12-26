//! The DHCP client, which gets an address for the card (RFC 2131).

mod message;

use core::time::Duration;

use abi::{Address, LeaseState};

use crate::ethernet::HardwareAddress;
use crate::random::Generator;
use crate::settings::Settings;

pub(crate) use message::{CLIENT_PORT, MESSAGE_BYTES, Request, SERVER_PORT, is_reply};
use message::{Grant, Kind, Reply};

const REQUESTS: u32 = 4;
const PROBES: u32 = 2;
const PROBE_INTERVAL: Duration = Duration::from_secs(1);
const AFTER_CONFLICT: Duration = Duration::from_secs(10);
const CONFIRMING_TIME: Duration = Duration::from_secs(10);
/// Between two requests for more time.
const SHORTEST_RENEWAL_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug)]
struct Lease {
    settings: Settings,
    address: Address,
    server: Address,
    times: Option<Times>,
}

/// Moments in the life of a lease.
#[derive(Clone, Copy, Debug)]
struct Times {
    renewal: Duration,
    rebinding: Duration,
    end: Duration,
}

impl Lease {
    fn new(grant: &Grant, server: Address, asked_at: Duration) -> Self {
        let at = |seconds: u32| asked_at + Duration::from_secs(u64::from(seconds));
        Self {
            settings: Settings {
                network: Some(grant.network),
                gateway: grant.gateway,
                name_servers: grant.name_servers,
            },
            address: grant.network.address,
            server,
            times: grant.times.map(|times| Times {
                renewal: at(times.renewal),
                rebinding: at(times.rebinding),
                end: at(times.end),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    /// Not in use.
    Idle,
    Discovering,
    Requesting {
        address: Address,
        server: Address,
    },
    Checking(Lease),
    Bound(Lease),
    Renewing(Lease),
    Rebinding(Lease),
    Confirming {
        lease: Lease,
        until: Duration,
    },
}

/// What the client wants done.
pub(crate) enum Action {
    /// These settings apply from now on.
    Apply(Settings),
    /// To all machines, or to one server.
    Send(Request, Option<Address>),
    /// Ask with ARP who has the address.
    Probe(Address),
}

pub(crate) struct Client {
    phase: Phase,
    has_link: bool,
    transaction: u32,
    /// Messages sent in this phase.
    attempts: u32,
    /// When the phase goes on by itself.
    next: Option<Duration>,
    /// When the first message of this phase was sent, from which the lease counts.
    asked_at: Duration,
    new_settings: Option<Settings>,
    /// An address that another machine has, and the server that offered it.
    declined: Option<(Address, Address)>,
}

impl Client {
    pub const fn new() -> Self {
        Self {
            phase: Phase::Idle,
            has_link: false,
            transaction: 0,
            attempts: 0,
            next: None,
            asked_at: Duration::ZERO,
            new_settings: None,
            declined: None,
        }
    }

    pub fn start(&mut self, now: Duration, generator: &mut Generator) {
        self.stop();
        self.discover(now, generator);
    }

    pub fn stop(&mut self) {
        *self = Self { has_link: self.has_link, ..Self::new() };
    }

    pub fn set_link(&mut self, is_up: bool, now: Duration, generator: &mut Generator) {
        self.has_link = is_up;
        match self.lease() {
            Some(lease) if is_up => {
                self.transaction = generator.next_u32();
                self.enter(Phase::Confirming { lease, until: now + CONFIRMING_TIME }, Some(now));
            }
            None if !matches!(self.phase, Phase::Idle) => self.discover(now, generator),
            _ => {}
        }
    }

    /// The lease that the card works with.
    fn lease(&self) -> Option<Lease> {
        match self.phase {
            Phase::Bound(lease)
            | Phase::Renewing(lease)
            | Phase::Rebinding(lease)
            | Phase::Confirming { lease, .. } => Some(lease),
            _ => None,
        }
    }

    pub fn state(&self) -> LeaseState {
        if !self.has_link {
            return LeaseState::Idle;
        }
        match self.phase {
            Phase::Idle => LeaseState::Idle,
            Phase::Discovering => LeaseState::Discovering,
            Phase::Requesting { .. } => LeaseState::Requesting,
            Phase::Checking(_) => LeaseState::Checking,
            Phase::Bound(_) => LeaseState::Bound,
            Phase::Renewing(_) => LeaseState::Renewing,
            Phase::Rebinding(_) => LeaseState::Rebinding,
            Phase::Confirming { .. } => LeaseState::Confirming,
        }
    }

    pub fn end_of_lease(&self) -> Option<Duration> {
        Some(self.lease()?.times?.end)
    }

    /// An address that the card may get but doesn't have yet.
    pub fn offered(&self) -> Option<Address> {
        match self.phase {
            Phase::Requesting { address, .. } => Some(address),
            _ => None,
        }
    }

    fn enter(&mut self, phase: Phase, next: Option<Duration>) {
        self.phase = phase;
        self.attempts = 0;
        self.next = next;
    }

    fn discover(&mut self, at: Duration, generator: &mut Generator) {
        self.transaction = generator.next_u32();
        self.enter(Phase::Discovering, Some(at));
    }

    /// Takes the address away from the card and looks for a new one.
    fn lose_lease(&mut self, now: Duration, generator: &mut Generator) {
        self.new_settings = Some(Settings::default());
        self.discover(now, generator);
    }

    fn bind(&mut self, lease: Lease) {
        self.new_settings = Some(lease.settings);
        self.enter(Phase::Bound(lease), lease.times.map(|times| times.renewal));
    }

    pub fn receive(
        &mut self,
        message: &[u8],
        now: Duration,
        generator: &mut Generator,
        hardware: HardwareAddress,
    ) {
        let Some(reply) = Reply::parse(message) else { return };
        if reply.transaction != self.transaction || reply.hardware != hardware || self.attempts == 0
        {
            return;
        }
        let granted = reply.grant.map(|grant| Lease::new(&grant, reply.server, self.asked_at));
        match (self.phase, reply.kind) {
            (Phase::Discovering, Kind::Offer) => {
                if let Some(Lease { address, server, .. }) = granted {
                    self.enter(Phase::Requesting { address, server }, Some(now));
                }
            }
            (Phase::Requesting { address, server }, kind) if server == reply.server => {
                match (kind, granted) {
                    (Kind::Acknowledge, Some(lease)) if lease.address == address => {
                        self.enter(Phase::Checking(lease), Some(now));
                    }
                    // The same server may offer the same address again at once.
                    (Kind::Refuse, _) => self.discover(now + wait(0, generator), generator),
                    _ => {}
                }
            }
            (Phase::Renewing(lease), kind) if lease.server == reply.server => {
                self.receive_extension(kind, lease, granted, now, generator);
            }
            (Phase::Rebinding(lease) | Phase::Confirming { lease, .. }, kind) => {
                self.receive_extension(kind, lease, granted, now, generator);
            }
            _ => {}
        }
    }

    fn receive_extension(
        &mut self,
        kind: Kind,
        old: Lease,
        granted: Option<Lease>,
        now: Duration,
        generator: &mut Generator,
    ) {
        match (kind, granted) {
            (Kind::Acknowledge, Some(lease)) if lease.address == old.address => self.bind(lease),
            (Kind::Refuse, _) => self.lose_lease(now, generator),
            _ => {}
        }
    }

    /// Another machine uses this address, or is about to.
    pub fn report_user(&mut self, address: Address, now: Duration, generator: &mut Generator) {
        if let Phase::Checking(lease) = self.phase
            && lease.address == address
        {
            self.declined = Some((address, lease.server));
            self.discover(now + AFTER_CONFLICT, generator);
        }
    }

    pub fn next_deadline(&self, now: Duration) -> Option<Duration> {
        if self.new_settings.is_some() || self.declined.is_some() && self.has_link {
            return Some(now);
        }
        let next = self.next.filter(|_| self.has_link);
        [next, self.end_of_lease()].into_iter().flatten().min()
    }

    /// The next thing to do at this moment.
    pub fn next_action(&mut self, now: Duration, generator: &mut Generator) -> Option<Action> {
        if self.end_of_lease().is_some_and(|end| end <= now) {
            self.lose_lease(now, generator);
        }
        if let Some(settings) = self.new_settings.take() {
            return Some(Action::Apply(settings));
        }
        if !self.has_link {
            return None;
        }
        if let Some((address, server)) = self.declined.take() {
            let request = self.request(Kind::Decline, None, Some(address), Some(server));
            return Some(Action::Send(request, None));
        }
        if self.next.is_none_or(|next| next > now) {
            return None;
        }
        self.enter_next_phase(now, generator);
        self.act(now, generator)
    }

    /// Goes on to the next phase if the time of this one is over.
    fn enter_next_phase(&mut self, now: Duration, generator: &mut Generator) {
        match self.phase {
            Phase::Requesting { .. } if self.attempts >= REQUESTS => self.discover(now, generator),
            Phase::Confirming { lease, until } if until <= now => {
                self.enter(Phase::Bound(lease), lease.times.map(|times| times.renewal));
            }
            _ => {}
        }
        if let Phase::Bound(lease) = self.phase
            && lease.times.is_some_and(|times| times.renewal <= now)
        {
            self.transaction = generator.next_u32();
            self.enter(Phase::Renewing(lease), Some(now));
        }
        if let Phase::Renewing(lease) = self.phase
            && lease.times.is_some_and(|times| times.rebinding <= now)
        {
            self.transaction = generator.next_u32();
            self.enter(Phase::Rebinding(lease), Some(now));
        }
    }

    fn act(&mut self, now: Duration, generator: &mut Generator) -> Option<Action> {
        if self.attempts == 0 {
            self.asked_at = now;
        }
        let attempt = self.attempts;
        let until = |end: Option<Duration>| {
            let end = end.unwrap_or(now);
            (now + SHORTEST_RENEWAL_WAIT.max(end.saturating_sub(now) / 2)).min(end)
        };
        let (next, action) = match self.phase {
            Phase::Idle | Phase::Bound(_) => return None,
            Phase::Discovering => {
                let request = self.request(Kind::Discover, None, None, None);
                (now + wait(attempt, generator), Action::Send(request, None))
            }
            Phase::Requesting { address, server } => {
                let request = self.request(Kind::Request, None, Some(address), Some(server));
                (now + wait(attempt, generator), Action::Send(request, None))
            }
            Phase::Checking(lease) if attempt >= PROBES => {
                self.bind(lease);
                return self.new_settings.take().map(Action::Apply);
            }
            Phase::Checking(lease) => (now + PROBE_INTERVAL, Action::Probe(lease.address)),
            Phase::Renewing(lease) => {
                let request = self.request(Kind::Request, Some(lease.address), None, None);
                let next = until(lease.times.map(|times| times.rebinding));
                (next, Action::Send(request, Some(lease.server)))
            }
            Phase::Rebinding(lease) => {
                let request = self.request(Kind::Request, Some(lease.address), None, None);
                (until(lease.times.map(|times| times.end)), Action::Send(request, None))
            }
            Phase::Confirming { lease, until } => {
                let request = self.request(Kind::Request, None, Some(lease.address), None);
                ((now + wait(attempt, generator)).min(until), Action::Send(request, None))
            }
        };
        self.attempts = attempt.saturating_add(1);
        self.next = Some(next);
        Some(action)
    }

    fn request(
        &self,
        kind: Kind,
        current: Option<Address>,
        requested: Option<Address>,
        server: Option<Address>,
    ) -> Request {
        Request { kind, transaction: self.transaction, current, requested, server }
    }
}

/// From 4 to 64 seconds, plus or minus one.
fn wait(attempt: u32, generator: &mut Generator) -> Duration {
    const MOST_DOUBLINGS: u32 = 4;
    let seconds = 4 << attempt.min(MOST_DOUBLINGS);
    Duration::from_millis(seconds * 1000 - 1000 + u64::from(generator.next_u32() % 2001))
}
