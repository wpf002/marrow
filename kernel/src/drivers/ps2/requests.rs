//! Bytes for a PS/2 device, which acknowledges one before it takes the next. The driver goes on
//! meanwhile, so a device that is silent or missing holds nobody up.

use crate::time::Instant;
use alloc::collections::VecDeque;
use core::time::Duration;

const ACKNOWLEDGED: u8 = 0xfa;
const SEND_AGAIN: u8 = 0xfe;
const ANSWER_TIME: Duration = Duration::from_millis(500);
const MOST_TRIES: u32 = 3;
/// More than the longest list of bytes that a driver has.
const CAPACITY: usize = 16;

struct Sent {
    byte: u8,
    tries: u32,
    /// When the device counts as silent, or at once if it wants the byte again.
    retry_at: Instant,
}

/// What to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Send(u8),
    Nothing,
    /// The device didn't take this byte. Those after it are dropped as well.
    Failed(u8),
}

pub struct Requests {
    waiting: VecDeque<u8>,
    sent: Option<Sent>,
}

impl Requests {
    pub fn new() -> Self {
        Self { waiting: VecDeque::with_capacity(CAPACITY), sent: None }
    }

    pub fn is_idle(&self) -> bool {
        self.sent.is_none() && self.waiting.is_empty()
    }

    /// Drops everything that is under way.
    pub fn restart_with(&mut self, bytes: &[u8]) {
        self.sent = None;
        self.waiting.clear();
        self.waiting.extend(bytes);
    }

    pub fn next(&mut self, now: Instant) -> Next {
        if let Some(sent) = &mut self.sent {
            if now < sent.retry_at {
                return Next::Nothing;
            }
            let byte = sent.byte;
            if sent.tries == MOST_TRIES {
                self.restart_with(&[]);
                return Next::Failed(byte);
            }
            sent.tries += 1;
            sent.retry_at = now + ANSWER_TIME;
            return Next::Send(byte);
        }
        match self.waiting.pop_front() {
            Some(byte) => {
                self.sent = Some(Sent { byte, tries: 1, retry_at: now + ANSWER_TIME });
                Next::Send(byte)
            }
            None => Next::Nothing,
        }
    }

    /// Takes a byte from the device. Returns the one that it acknowledges, or `Err` with a byte that
    /// is no answer. `Ok(None)` asks for another try.
    pub fn take(&mut self, byte: u8, now: Instant) -> Result<Option<u8>, u8> {
        let Some(sent) = &mut self.sent else { return Err(byte) };
        match byte {
            ACKNOWLEDGED => Ok(self.sent.take().map(|sent| sent.byte)),
            SEND_AGAIN => {
                sent.retry_at = now;
                Ok(None)
            }
            _ => Err(byte),
        }
    }
}

impl Default for Requests {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: u64) -> Instant {
        Instant::from_nanoseconds(milliseconds * 1_000_000)
    }

    #[test]
    fn each_byte_waits_for_the_answer_to_the_last() {
        let mut requests = Requests::new();
        requests.restart_with(&[0xed, 2]);
        assert_eq!(requests.next(at(0)), Next::Send(0xed));
        assert_eq!(requests.next(at(499)), Next::Nothing);
        // A key pressed meanwhile is no answer.
        assert_eq!(requests.take(0x1e, at(1)), Err(0x1e));
        assert_eq!(requests.take(ACKNOWLEDGED, at(2)), Ok(Some(0xed)));
        assert_eq!(requests.next(at(2)), Next::Send(2));
        assert!(!requests.is_idle());
        assert_eq!(requests.take(ACKNOWLEDGED, at(3)), Ok(Some(2)));
        assert!(requests.is_idle());
        assert_eq!(requests.next(at(3)), Next::Nothing);
        assert_eq!(requests.take(ACKNOWLEDGED, at(4)), Err(ACKNOWLEDGED));
    }

    #[test]
    fn a_device_that_refuses_or_is_silent_gets_three_tries() {
        let mut requests = Requests::new();
        requests.restart_with(&[7, 8]);
        assert_eq!(requests.next(at(0)), Next::Send(7));
        assert_eq!(requests.take(SEND_AGAIN, at(5)), Ok(None));
        assert_eq!(requests.next(at(5)), Next::Send(7));
        assert_eq!(requests.next(at(504)), Next::Nothing);
        assert_eq!(requests.next(at(505)), Next::Send(7));
        assert_eq!(requests.next(at(1005)), Next::Failed(7));
        assert!(requests.is_idle());
    }
}
