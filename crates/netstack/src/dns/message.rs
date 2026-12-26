//! The format of DNS messages (RFC 1035).

use abi::{Address, Error, limits};

use crate::wire::{Writer, read, read_u16, read_u32};

const LABEL_BYTES: usize = 63;
/// A name with its end.
const NAME_BYTES: usize = 255;
/// A name of 255 bytes can't have more labels, and no sensible one is spread over more places.
const MOST_JUMPS: usize = 128;
const HEADER_BYTES: usize = 12;

const IS_RESPONSE: u16 = 0x8000;
const OPERATION: u16 = 0x7800;
const IS_CUT_OFF: u16 = 0x0200;
const WANTS_RECURSION: u16 = 0x0100;
const CODE: u16 = 0x000f;
const NO_ERROR: u16 = 0;
const NO_SUCH_NAME: u16 = 3;

const ADDRESS: u16 = 1;
const ALIAS: u16 = 5;
const INTERNET: u16 = 1;

pub(crate) const MOST_ALIASES: u32 = 8;

/// A name as it lies in messages, with a length before each label and all letters small.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Name {
    bytes: [u8; NAME_BYTES],
    length: usize,
}

impl Name {
    const EMPTY: Self = Self { bytes: [0; NAME_BYTES], length: 0 };

    fn push_label(&mut self, label: &[u8]) -> Option<()> {
        let end = self.length + 1 + label.len();
        // One byte is left for the end.
        let target = self.bytes.get_mut(self.length..end).filter(|_| end < NAME_BYTES)?;
        let (length, target) = target.split_first_mut()?;
        *length = u8::try_from(label.len()).ok()?;
        target.copy_from_slice(label);
        target.make_ascii_lowercase();
        self.length = end;
        Some(())
    }

    pub fn from_text(text: &str) -> Result<Self, Error> {
        let text = text.strip_suffix('.').unwrap_or(text);
        if text.len() > limits::HOST_NAME_BYTES {
            return Err(Error::TooLong);
        }
        let mut name = Self::EMPTY;
        let is_allowed = |byte: &u8| byte.is_ascii_alphanumeric() || b"-_".contains(byte);
        for label in text.as_bytes().split(|byte| *byte == b'.') {
            if !(1..=LABEL_BYTES).contains(&label.len()) || !label.iter().all(is_allowed) {
                return Err(Error::InvalidArgument);
            }
            name.push_label(label).ok_or(Error::TooLong)?;
        }
        Ok(name)
    }

    /// Reads the name at a place in a message. Gives the place after it as well. Each pointer must
    /// lead to before the part that it ends, so there is no way around in a circle.
    fn read(message: &[u8], start: usize) -> Option<(Self, usize)> {
        const POINTER: u8 = 0xc0;
        let mut name = Self::EMPTY;
        let (mut place, mut part, mut end) = (start, start, None);
        let mut jumps = 0;
        loop {
            let length = *message.get(place)?;
            if length == 0 {
                return Some((name, end.unwrap_or(place + 1)));
            }
            if length & POINTER == POINTER {
                let target = usize::from(read_u16(message, place)? & 0x3fff);
                jumps += 1;
                if target >= part || jumps > MOST_JUMPS {
                    return None;
                }
                end.get_or_insert(place + 2);
                (place, part) = (target, target);
                continue;
            }
            let length = usize::from(length);
            if length > LABEL_BYTES {
                return None;
            }
            name.push_label(message.get(place + 1..place + 1 + length)?)?;
            place += 1 + length;
        }
    }
}

/// Writes the question for the addresses of a name and gives its length.
pub(crate) fn write_question(id: u16, name: &Name, target: &mut [u8]) -> Option<usize> {
    let mut writer = Writer::new(target);
    writer.put_u16(id);
    writer.put_u16(WANTS_RECURSION);
    writer.put_u16(1);
    writer.put(&[0; 6]);
    writer.put(name.bytes.get(..name.length + 1)?);
    writer.put_u16(ADDRESS);
    writer.put_u16(INTERNET);
    writer.finish()
}

pub(crate) const LONGEST_QUESTION: usize = HEADER_BYTES + NAME_BYTES + 4;

/// The addresses of a name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResolvedAddresses {
    addresses: [Address; limits::RESOLVED_ADDRESSES],
    count: usize,
}

impl ResolvedAddresses {
    pub(crate) fn one(address: Address) -> Self {
        let mut addresses = Self::default();
        addresses.push(address);
        addresses
    }

    /// Addresses that there is no room for are left out.
    fn push(&mut self, address: Address) {
        if let Some(place) = self.addresses.get_mut(self.count) {
            *place = address;
            self.count += 1;
        }
    }

    pub fn as_slice(&self) -> &[Address] {
        self.addresses.get(..self.count).unwrap_or_default()
    }
}

/// What a response says. Lifetimes are in seconds.
#[expect(clippy::large_enum_variant, reason = "there is one at a time, for a moment")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Addresses {
        addresses: ResolvedAddresses,
        lifetime: u32,
    },
    /// The name is another one for this one, whose addresses are missing.
    Alias {
        name: Name,
        aliases: u32,
        lifetime: u32,
    },
    NoSuchName,
    /// The server can't help.
    Failed,
}

#[derive(Clone, Copy)]
struct Record<'a> {
    owner: Name,
    kind: u16,
    class: u16,
    lifetime: u32,
    data_start: usize,
    data: &'a [u8],
}

fn read_record(message: &[u8], start: usize) -> Option<(Record<'_>, usize)> {
    let (owner, place) = Name::read(message, start)?;
    let data_start = place + 10;
    let data_end = data_start + usize::from(read_u16(message, place + 8)?);
    let lifetime = read_u32(message, place + 4)?;
    let record = Record {
        owner,
        kind: read_u16(message, place)?,
        class: read_u16(message, place + 2)?,
        // RFC 2181, section 8.
        lifetime: if lifetime > i32::MAX as u32 { 0 } else { lifetime },
        data_start,
        data: message.get(data_start..data_end)?,
    };
    Some((record, data_end))
}

/// The records of the answer, up to the first one that is malformed.
fn records(message: &[u8], start: usize, count: u16) -> impl Iterator<Item = Record<'_>> {
    let mut place = start;
    (0..count).map_while(move |_| {
        let (record, end) = read_record(message, place)?;
        place = end;
        Some(record)
    })
}

/// `None` if the message isn't the response to this question. `aliases` were followed already.
pub(crate) fn read_response(
    message: &[u8],
    id: u16,
    question: &Name,
    aliases: u32,
) -> Option<Answer> {
    let flags = read_u16(message, 2)?;
    let (name, place) = Name::read(message, HEADER_BYTES)?;
    let is_answer = read_u16(message, 0)? == id
        && flags & (IS_RESPONSE | OPERATION) == IS_RESPONSE
        && read_u16(message, 4)? == 1
        && name == *question
        && read_u16(message, place)? == ADDRESS
        && read_u16(message, place + 2)? == INTERNET;
    if !is_answer {
        return None;
    }
    match flags & CODE {
        NO_ERROR => {}
        NO_SUCH_NAME => return Some(Answer::NoSuchName),
        _ => return Some(Answer::Failed),
    }
    let count = read_u16(message, 6)?;
    let answer = follow(|| records(message, place + 4, count), message, name, aliases);
    let is_cut_off = flags & IS_CUT_OFF != 0;
    Some(if answer == Answer::NoSuchName && is_cut_off { Answer::Failed } else { answer })
}

/// Goes from alias to alias until one has addresses. The records may be in any order.
fn follow<'a, Records: Iterator<Item = Record<'a>>>(
    records: impl Fn() -> Records,
    message: &[u8],
    question: Name,
    mut aliases: u32,
) -> Answer {
    let (mut name, mut lifetime) = (question, u32::MAX);
    loop {
        let of_name =
            || records().filter(|record| record.class == INTERNET && record.owner == name);
        let mut addresses = ResolvedAddresses::default();
        let mut shortest = lifetime;
        for record in of_name().filter(|record| record.kind == ADDRESS) {
            if let Some(address) = read(record.data, 0).filter(|_| record.data.len() == 4) {
                addresses.push(address);
                shortest = shortest.min(record.lifetime);
            }
        }
        if !addresses.as_slice().is_empty() {
            return Answer::Addresses { addresses, lifetime: shortest };
        }
        let alias = of_name()
            .find(|record| record.kind == ALIAS)
            .and_then(|record| Some((Name::read(message, record.data_start)?.0, record.lifetime)));
        let Some((target, alias_lifetime)) = alias else { break };
        aliases += 1;
        if aliases > MOST_ALIASES {
            return Answer::Failed;
        }
        name = target;
        lifetime = lifetime.min(alias_lifetime);
    }
    if name == question { Answer::NoSuchName } else { Answer::Alias { name, aliases, lifetime } }
}
