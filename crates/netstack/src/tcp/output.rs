//! What a connection sends, and when.

use core::time::Duration;

use abi::Error;

use super::buffers::RECEIVE_BYTES;
use super::connection::{Acknowledge, Connection, State, Timer};
use super::segment::{self, Header, LARGEST_SEGMENT, Reset};
use super::sequence::Sequence;

const PATIENCE: Duration = Duration::from_secs(120);
const OPENING_PATIENCE: Duration = Duration::from_secs(180);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    /// The next part of the output. After a loss it may have been sent before.
    Go,
    /// The oldest segment again, because the peer asks for it.
    Resend,
    /// The next byte, to a peer without room for it.
    Probe,
    Acknowledge,
}

/// A segment that can be sent now.
#[derive(Clone, Copy, Debug)]
struct Plan {
    purpose: Purpose,
    sequence: Sequence,
    /// Where the data lies in the output.
    offset: usize,
    length: usize,
    synchronizes: bool,
    finishes: bool,
}

impl Plan {
    fn end(&self) -> Sequence {
        let flags = u32::from(self.synchronizes) + u32::from(self.finishes);
        self.sequence.after(self.length as u32 + flags)
    }
}

impl Connection {
    fn plan(&self) -> Option<Plan> {
        let empty = Plan {
            purpose: Purpose::Acknowledge,
            sequence: self.current_sequence(),
            offset: 0,
            length: 0,
            synchronizes: false,
            finishes: false,
        };
        match self.state {
            State::Free | State::Closed => return None,
            State::SynSent | State::SynReceived if self.next == self.initial => {
                let sequence = self.initial;
                return Some(Plan { purpose: Purpose::Go, sequence, synchronizes: true, ..empty });
            }
            State::SynSent => return None,
            State::SynReceived | State::TimeWait => {}
            _ => {
                let plan = self.plan_again().or_else(|| self.plan_data());
                if plan.is_some() {
                    return plan;
                }
            }
        }
        (self.acknowledge == Acknowledge::Now).then_some(empty)
    }

    /// What must go out although the peer has seen it, or has no room.
    fn plan_again(&self) -> Option<Plan> {
        let sequence = self.unacknowledged;
        let (purpose, longest) = if self.must_resend {
            (Purpose::Resend, self.highest.distance_from(sequence) as usize)
        } else if self.must_probe {
            let window = self.send_window as usize;
            (if window == 0 { Purpose::Probe } else { Purpose::Go }, window.max(1))
        } else {
            return None;
        };
        let available = self.output.length();
        let length = available.min(self.segment_size).min(longest);
        let finishes = self.needs_finish() && length == available && longest > length;
        let is_empty = length == 0 && !finishes;
        (!is_empty).then_some(Plan {
            purpose,
            sequence,
            offset: 0,
            length,
            synchronizes: false,
            finishes,
        })
    }

    fn needs_finish(&self) -> bool {
        self.is_finishing && self.finish_end != Some(self.unacknowledged)
    }

    fn plan_data(&self) -> Option<Plan> {
        let in_flight = self.next.distance_from(self.unacknowledged);
        let offset = in_flight as usize;
        // After `FIN`, the offset is past the end.
        let unsent = self.output.length().checked_sub(offset)?;
        let window = self.send_window.min(self.congestion.window);
        let allowed = window.saturating_sub(in_flight) as usize;
        let length = unsent.min(self.segment_size).min(allowed);
        let is_last = length == unsent;
        let finishes = self.needs_finish() && is_last && allowed > length;
        if length == 0 && !finishes {
            return None;
        }
        // Nagle's rule: only one small segment is on its way.
        let is_alone = self.highest == self.unacknowledged;
        let was_sent = self.next.is_before(self.highest);
        let is_worth_it = length == self.segment_size
            || is_last && (finishes || is_alone || was_sent || self.is_finishing)
            || 2 * length >= self.largest_window as usize;
        is_worth_it.then_some(Plan {
            purpose: Purpose::Go,
            sequence: self.next,
            offset,
            length,
            synchronizes: false,
            finishes,
        })
    }

    /// The number in a segment without data. It must lie in the peer's window, which a probe
    /// doesn't.
    pub(super) fn current_sequence(&self) -> Sequence {
        let sent = self.highest.distance_from(self.unacknowledged);
        self.unacknowledged.after(sent.min(self.send_window))
    }

    pub fn wants_to_send(&self) -> bool {
        self.plan().is_some()
    }

    /// Writes the next segment and gives its length.
    pub fn send(&mut self, now: Duration, target: &mut [u8]) -> Option<usize> {
        let plan = self.plan()?;
        let knows_peer = self.state != State::SynSent;
        if knows_peer {
            self.announced = self.window_end();
        }
        let window = if knows_peer {
            self.announced.distance_from(self.expected)
        } else {
            RECEIVE_BYTES as u32
        };
        let header = Header {
            source_port: self.local.port,
            destination_port: self.peer.port,
            sequence: plan.sequence,
            acknowledgement: knows_peer.then_some(self.expected),
            synchronizes: plan.synchronizes,
            finishes: plan.finishes,
            resets: false,
            pushes: plan.length > 0 && plan.offset + plan.length == self.output.length(),
            window: u16::try_from(window).unwrap_or(u16::MAX),
            largest_segment: plan.synchronizes.then_some(LARGEST_SEGMENT as u16),
        };
        let addresses = (self.local.address, self.peer.address);
        let length = segment::build(&header, addresses, target, plan.length, |data| {
            self.output.read(plan.offset, data);
        });
        self.acknowledge = Acknowledge::No;
        self.unanswered = 0;
        self.note_sent(&plan, now);
        length
    }

    fn note_sent(&mut self, plan: &Plan, now: Duration) {
        let end = plan.end();
        if plan.finishes {
            self.finish_end = Some(end);
        }
        match plan.purpose {
            Purpose::Acknowledge => return,
            Purpose::Go => {
                let is_alone = self.highest == self.unacknowledged;
                if is_alone && now.saturating_sub(self.sent_at) > self.timing.timeout() {
                    self.congestion.restart();
                }
                self.must_probe = false;
                if plan.sequence.is_before(self.highest) {
                    self.sample = None;
                } else if self.sample.is_none() {
                    self.sample = Some((end, now));
                }
                self.next = self.next.max(end);
            }
            Purpose::Resend => {
                self.must_resend = false;
                self.sample = None;
                self.timer = None;
            }
            Purpose::Probe => {
                self.must_probe = false;
                self.timing.back_off();
            }
        }
        self.sent_at = now;
        self.highest = self.highest.max(end);
        self.waiting_since.get_or_insert(now);
        self.arrange_timer(now);
    }

    /// Starts the timer that the connection needs, unless it runs.
    pub(super) fn arrange_timer(&mut self, now: Duration) {
        let end = now + self.timing.timeout();
        let is_waiting = self.next != self.unacknowledged;
        self.timer = match (self.state, self.timer) {
            (State::Free | State::Closed | State::TimeWait, _) => None,
            (_, Some(Timer::Resend(at))) if is_waiting => Some(Timer::Resend(at)),
            _ if is_waiting => Some(Timer::Resend(end)),
            (_, Some(Timer::Probe(at))) if self.lacks_window() => Some(Timer::Probe(at)),
            _ if self.lacks_window() => Some(Timer::Probe(end)),
            _ => None,
        };
    }

    /// Whether nothing is on its way that could bring news of the window, and nothing can be sent
    /// without them.
    fn lacks_window(&self) -> bool {
        !self.is_opening()
            && !self.must_probe
            && (self.output.length() > 0 || self.needs_finish())
            && self.plan_again().is_none()
            && self.plan_data().is_none()
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        let timer = self.timer.map(|(Timer::Resend(at) | Timer::Probe(at))| at);
        let acknowledge = match self.acknowledge {
            Acknowledge::At(at) => Some(at),
            _ => None,
        };
        [timer, acknowledge, self.expires, self.gives_up_at()].into_iter().flatten().min()
    }

    fn gives_up_at(&self) -> Option<Duration> {
        let patience = if self.is_opening() { OPENING_PATIENCE } else { PATIENCE };
        self.waiting_since.map(|since| since + patience)
    }

    pub fn run_timers(&mut self, now: Duration) -> Option<Reset> {
        if self.next_deadline().is_none_or(|deadline| deadline > now) {
            return None;
        }
        if self.expires.is_some_and(|at| at <= now) {
            if matches!(self.state, State::TimeWait | State::FinWait2) {
                self.end();
                return None;
            }
            return Some(self.abort());
        }
        if self.gives_up_at().is_some_and(|at| at <= now) {
            let reset = (!self.is_opening()).then(|| self.abort());
            self.fail(Error::TimedOut);
            return reset;
        }
        if matches!(self.acknowledge, Acknowledge::At(at) if at <= now) {
            self.acknowledge = Acknowledge::Now;
        }
        match self.timer {
            Some(Timer::Resend(at)) if at <= now => self.time_out(),
            Some(Timer::Probe(at)) if at <= now => {
                self.timer = None;
                self.must_probe = true;
            }
            _ => {}
        }
        self.arrange_timer(now);
        None
    }

    /// All that is on its way counts as lost, and goes again from the start.
    fn time_out(&mut self) {
        let in_flight = self.highest.distance_from(self.unacknowledged);
        self.congestion.time_out(in_flight, self.highest, !self.timing.has_backed_off());
        self.timing.back_off();
        self.next = self.unacknowledged;
        self.must_resend = false;
        self.sample = None;
        self.timer = None;
    }

    /// The link is back, so what was lost meanwhile needn't wait for its time.
    pub fn hurry(&mut self, now: Duration) {
        if let Some(Timer::Resend(at) | Timer::Probe(at)) = &mut self.timer {
            *at = (*at).min(now);
        }
    }
}
