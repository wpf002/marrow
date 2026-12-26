//! Finds the addresses of names with the help of name servers.

mod message;

use alloc::vec::Vec;
use core::time::Duration;

use abi::{Address, Error, NAME_SERVERS, SocketAddress};

use crate::changes::Changes;
use crate::wire::{LOOPBACK, UNSPECIFIED};

pub use message::ResolvedAddresses;
use message::{Answer, Name, read_response};
pub(crate) use message::{LONGEST_QUESTION, write_question};

/// Names that can be looked for at one time.
pub const QUERIES: usize = 8;
pub(crate) const SERVER_PORT: u16 = 53;

const CACHED_NAMES: usize = 64;
const LONGEST_LIFETIME: u32 = 24 * 60 * 60;
const ANSWER_TIME: Duration = Duration::from_secs(2);
const ROUNDS: usize = 2;

/// What the answer to a question must match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Question {
    server: SocketAddress,
    port: u16,
    id: u16,
}

struct Search {
    wanted: Name,
    /// The last alias of the wanted name.
    current: Name,
    aliases: u32,
    lifetime: u32,
    /// Servers that were asked for the current name.
    attempts: usize,
    /// When the next one is asked.
    next: Duration,
    question: Option<Question>,
}

#[expect(clippy::large_enum_variant, reason = "the table must have room for the largest anyway")]
enum Query {
    Free,
    Searching(Search),
    Done(Result<ResolvedAddresses, Error>),
}

struct CachedName {
    name: Name,
    addresses: ResolvedAddresses,
    expires: Duration,
}

pub(crate) struct Resolver {
    queries: Vec<Query>,
    cache: Vec<CachedName>,
}

impl Resolver {
    pub fn new() -> Self {
        Self {
            queries: (0..QUERIES).map(|_| Query::Free).collect(),
            cache: Vec::with_capacity(CACHED_NAMES),
        }
    }

    pub fn start(&mut self, name: &str, has_server: bool, now: Duration) -> Result<usize, Error> {
        let index = self.queries.iter().position(|query| matches!(query, Query::Free));
        let index = index.ok_or(Error::LimitReached)?;
        self.queries[index] = match find_without_server(name)? {
            Some(address) => Query::Done(Ok(ResolvedAddresses::one(address))),
            None => self.look_up(Name::from_text(name)?, has_server, now)?,
        };
        Ok(index)
    }

    fn look_up(&self, name: Name, has_server: bool, now: Duration) -> Result<Query, Error> {
        let mut cached = self.cache.iter().filter(|entry| entry.expires > now);
        if let Some(entry) = cached.find(|entry| entry.name == name) {
            return Ok(Query::Done(Ok(entry.addresses)));
        }
        if !has_server {
            return Err(Error::NoNetwork);
        }
        Ok(Query::Searching(Search {
            wanted: name,
            current: name,
            aliases: 0,
            lifetime: LONGEST_LIFETIME,
            attempts: 0,
            next: now,
            question: None,
        }))
    }

    pub fn result(&self, index: usize) -> Option<Result<ResolvedAddresses, Error>> {
        match self.queries.get(index) {
            Some(Query::Searching(_)) => None,
            Some(Query::Done(result)) => Some(*result),
            Some(Query::Free) | None => Some(Err(Error::InvalidArgument)),
        }
    }

    pub fn end(&mut self, index: usize) {
        if let Some(query) = self.queries.get_mut(index) {
            *query = Query::Free;
        }
    }

    /// What was known came from another network.
    pub fn reset(&mut self, changes: &mut Changes) {
        self.cache.clear();
        for (index, query) in self.queries.iter_mut().enumerate() {
            if matches!(query, Query::Searching(_)) {
                *query = Query::Done(Err(Error::NoNetwork));
                changes.queries.insert(index);
            }
        }
    }

    fn searches(&self) -> impl Iterator<Item = &Search> {
        self.queries.iter().filter_map(|query| match query {
            Query::Searching(search) => Some(search),
            _ => None,
        })
    }

    pub fn has_port(&self, port: u16) -> bool {
        self.searches().any(|search| search.question.is_some_and(|sent| sent.port == port))
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.searches().map(|search| search.next).min()
    }

    /// Whether a question is due. Searches that have asked all servers end here.
    pub fn is_due(
        &mut self,
        servers: &[Address; NAME_SERVERS],
        now: Duration,
        changes: &mut Changes,
    ) -> bool {
        let count = servers.iter().filter(|server| **server != UNSPECIFIED).count();
        for (index, query) in self.queries.iter_mut().enumerate() {
            let Query::Searching(search) = query else { continue };
            if search.next <= now {
                if search.attempts < ROUNDS * count {
                    return true;
                }
                *query = Query::Done(Err(Error::TimedOut));
                changes.queries.insert(index);
            }
        }
        false
    }

    /// The next question that is due, and the server that it goes to.
    pub fn ask(
        &mut self,
        servers: &[Address; NAME_SERVERS],
        (id, port): (u16, u16),
        now: Duration,
    ) -> Option<(SocketAddress, Name)> {
        let count = servers.iter().filter(|server| **server != UNSPECIFIED).count();
        let mut searches = self.queries.iter_mut().filter_map(|query| match query {
            Query::Searching(search) => Some(search),
            _ => None,
        });
        let search = searches.find(|search| search.next <= now)?;
        let server = *servers.get(search.attempts.checked_rem(count)?)?;
        let server = SocketAddress::new(server, SERVER_PORT);
        search.question = Some(Question { server, port, id });
        search.attempts += 1;
        search.next = now + ANSWER_TIME;
        Some((server, search.current))
    }

    /// False if the datagram isn't for the resolver.
    pub fn receive(
        &mut self,
        port: u16,
        sender: SocketAddress,
        message: &[u8],
        now: Duration,
        changes: &mut Changes,
    ) -> bool {
        let found = self.queries.iter_mut().enumerate().find_map(|(index, query)| match query {
            Query::Searching(search) => {
                let question = search.question.filter(|sent| sent.port == port)?;
                Some((index, question, search))
            }
            _ => None,
        });
        let Some((index, question, search)) = found else { return false };
        if question.server != sender {
            return true;
        }
        let answer = read_response(message, question.id, &search.current, search.aliases);
        let result = match answer {
            None => return true,
            Some(Answer::Failed) => {
                search.question = None;
                search.next = now;
                return true;
            }
            Some(Answer::Alias { name, aliases, lifetime }) => {
                search.current = name;
                search.aliases = aliases;
                search.lifetime = search.lifetime.min(lifetime);
                search.question = None;
                search.attempts = 0;
                search.next = now;
                return true;
            }
            Some(Answer::NoSuchName) => Err(Error::NoSuchName),
            Some(Answer::Addresses { addresses, lifetime }) => {
                let (name, lifetime) = (search.wanted, search.lifetime.min(lifetime));
                self.remember(name, addresses, lifetime, now);
                Ok(addresses)
            }
        };
        self.queries[index] = Query::Done(result);
        changes.queries.insert(index);
        true
    }

    fn remember(&mut self, name: Name, addresses: ResolvedAddresses, lifetime: u32, now: Duration) {
        self.cache.retain(|entry| entry.name != name && entry.expires > now);
        if lifetime == 0 {
            return;
        }
        if self.cache.len() >= CACHED_NAMES
            && let Some((first, _)) =
                self.cache.iter().enumerate().min_by_key(|(_, entry)| entry.expires)
        {
            self.cache.swap_remove(first);
        }
        let expires = now + Duration::from_secs(u64::from(lifetime));
        self.cache.push(CachedName { name, addresses, expires });
    }
}

/// The address that a text stands for by itself. A name whose last label is a number can only be
/// an address that is wrong.
fn find_without_server(text: &str) -> Result<Option<Address>, Error> {
    let name = text.strip_suffix('.').unwrap_or(text);
    if name.eq_ignore_ascii_case("localhost") {
        return Ok(Some(LOOPBACK));
    }
    let last = name.rsplit('.').next().unwrap_or_default();
    if last.is_empty() || !last.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    let mut address = [0; 4];
    let mut parts = name.split('.');
    for place in &mut address {
        let part = parts.next().filter(|part| part.len() <= 3);
        let digits = part.filter(|part| part.bytes().all(|byte| byte.is_ascii_digit()));
        *place = digits.and_then(|part| part.parse().ok()).ok_or(Error::InvalidArgument)?;
    }
    if parts.next().is_some() { Err(Error::InvalidArgument) } else { Ok(Some(address)) }
}
