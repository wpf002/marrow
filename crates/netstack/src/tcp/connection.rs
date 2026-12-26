//! One connection: its states and what arrives for it (RFC 9293, section 3.10).

use core::time::Duration;

use abi::{Error, SYSTEM_USER, SocketAddress};

use super::Step;
use super::buffers::{RECEIVE_BYTES, ReceiveBuffer, SendBuffer};
use super::congestion::Congestion;
use super::segment::{LARGEST_SEGMENT, Reset, Segment};
use super::sequence::Sequence;
use super::timing::Timing;
use crate::rate::RateLimit;

/// What a peer takes that doesn't say how much.
const DEFAULT_SEGMENT: usize = 536;
/// Less would waste nearly all of each packet.
const SMALLEST_SEGMENT: usize = 64;
const CHALLENGES_PER_SECOND: u32 = 10;
const ACKNOWLEDGE_DELAY: Duration = Duration::from_millis(40);
/// Twice as long as a segment may live, and how long a connection without a program may stand
/// still.
pub(super) const CLOSING_TIME: Duration = Duration::from_secs(60);
/// How much of the room that a program makes is announced at once.
const WINDOW_STEP: u32 = LARGEST_SEGMENT as u32;
/// One call holds up all others for the time of its copy.
const LARGEST_COPY: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// The place in the table is empty.
    Free,
    /// Over or failed, but a program still has it.
    Closed,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    Closing,
    TimeWait,
    CloseWait,
    LastAck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Acknowledge {
    No,
    At(Duration),
    Now,
}

/// Only one of them runs at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Timer {
    /// For what is on its way.
    Resend(Duration),
    /// For a peer that has no room.
    Probe(Duration),
}

pub(crate) struct Connection {
    pub state: State,
    pub local: SocketAddress,
    pub peer: SocketAddress,
    /// Whether a program has it.
    pub is_held: bool,
    /// The user whose limit it counts for, until it is abandoned.
    pub user: u32,
    /// The listener whose program hasn't accepted it yet.
    pub listener: Option<usize>,
    /// Grows with each connection.
    pub order: u64,
    /// Somebody who waits for this connection should look again.
    pub has_changed: bool,
    pub(super) error: Option<Error>,

    pub(super) output: SendBuffer,
    pub(super) initial: Sequence,
    /// The oldest number that the peer hasn't acknowledged.
    pub(super) unacknowledged: Sequence,
    /// What is sent next. It goes back when a segment is lost.
    pub(super) next: Sequence,
    /// The end of all that was ever sent.
    pub(super) highest: Sequence,
    pub(super) send_window: u32,
    /// The segment that the window came with, by its number and its acknowledgement.
    window_from: (Sequence, Sequence),
    pub(super) largest_window: u32,
    pub(super) segment_size: usize,
    /// The program sends nothing after what is in the buffer.
    pub(super) is_finishing: bool,
    /// The number after `FIN`, once that was sent.
    pub(super) finish_end: Option<Sequence>,
    pub(super) must_resend: bool,
    pub(super) must_probe: bool,
    pub(super) congestion: Congestion,
    pub(super) timing: Timing,
    /// The end of a segment that was sent once, and when.
    pub(super) sample: Option<(Sequence, Duration)>,
    pub(super) timer: Option<Timer>,
    /// Since when the peer owes an answer.
    pub(super) waiting_since: Option<Duration>,
    pub(super) sent_at: Duration,

    pub(super) input: ReceiveBuffer,
    /// The next number that the peer has to send.
    pub(super) expected: Sequence,
    /// The end of the window that the peer knows. It never goes back.
    pub(super) announced: Sequence,
    peer_initial: Sequence,
    /// The number of the peer's `FIN`.
    finish_at: Option<Sequence>,
    /// Everything that the peer sends has arrived.
    has_ended: bool,
    pub(super) acknowledge: Acknowledge,
    /// Bytes that arrived since the last acknowledgement.
    pub(super) unanswered: usize,
    /// How long the peer's full segments seem to be.
    arriving_size: usize,
    challenges: RateLimit,
    /// The end of `TIME-WAIT` or of the patience with a connection that no program has.
    pub(super) expires: Option<Duration>,
}

impl Connection {
    pub fn new() -> Self {
        Self::with_buffers(SendBuffer::new(), ReceiveBuffer::new())
    }

    fn with_buffers(output: SendBuffer, input: ReceiveBuffer) -> Self {
        let zero = Sequence::default();
        Self {
            state: State::Free,
            local: SocketAddress::default(),
            peer: SocketAddress::default(),
            is_held: false,
            user: SYSTEM_USER,
            listener: None,
            order: 0,
            has_changed: false,
            error: None,
            output,
            initial: zero,
            unacknowledged: zero,
            next: zero,
            highest: zero,
            send_window: 0,
            window_from: (zero, zero),
            largest_window: 0,
            segment_size: DEFAULT_SEGMENT,
            is_finishing: false,
            finish_end: None,
            must_resend: false,
            must_probe: false,
            congestion: Congestion::new(DEFAULT_SEGMENT as u32, zero, false),
            timing: Timing::new(),
            sample: None,
            timer: None,
            waiting_since: None,
            sent_at: Duration::ZERO,
            input,
            expected: zero,
            announced: zero,
            peer_initial: zero,
            finish_at: None,
            has_ended: false,
            acknowledge: Acknowledge::No,
            unanswered: 0,
            arriving_size: DEFAULT_SEGMENT,
            challenges: RateLimit::default(),
            expires: None,
        }
    }

    /// Makes the place in the table empty. The buffers stay allocated.
    pub fn free(&mut self) {
        let mut output = core::mem::take(&mut self.output);
        let mut input = core::mem::take(&mut self.input);
        output.clear();
        input.clear();
        *self = Self::with_buffers(output, input);
    }

    /// Prepares to send `SYN`, on an empty place in the table.
    pub fn open(
        &mut self,
        (local, peer): (SocketAddress, SocketAddress),
        initial: Sequence,
        now: Duration,
    ) {
        self.state = State::SynSent;
        (self.local, self.peer) = (local, peer);
        self.initial = initial;
        (self.unacknowledged, self.next, self.highest) = (initial, initial, initial);
        self.waiting_since = Some(now);
    }

    /// Prepares to answer the `SYN` of a peer, after [`Self::open`].
    pub fn answer_open(&mut self, segment: &Segment<'_>) {
        self.state = State::SynReceived;
        self.take_peer_start(segment);
    }

    fn take_peer_start(&mut self, segment: &Segment<'_>) {
        let header = &segment.header;
        self.peer_initial = header.sequence;
        self.expected = header.sequence.after(1);
        self.announced = self.expected.after(RECEIVE_BYTES as u32);
        self.send_window = u32::from(header.window);
        self.largest_window = self.send_window;
        self.window_from = (header.sequence, self.initial);
        let size = header.largest_segment.map_or(DEFAULT_SEGMENT, usize::from);
        self.segment_size = size.clamp(SMALLEST_SEGMENT, LARGEST_SEGMENT);
    }

    pub fn has_sent_first(&self, sequence: Sequence) -> bool {
        sequence == self.initial && self.highest.is_after(sequence)
    }

    pub fn is_opening(&self) -> bool {
        matches!(self.state, State::SynSent | State::SynReceived)
    }

    /// Whether no program has it and none can get it.
    pub fn is_abandoned(&self) -> bool {
        !self.is_held && self.listener.is_none()
    }

    /// Whether `SYN` begins a new connection in place of this one, which has ended.
    pub fn gives_way_to(&self, segment: &Segment<'_>) -> bool {
        self.state == State::TimeWait
            && segment.header.synchronizes
            && segment.header.acknowledgement.is_none()
            && !segment.header.resets
            && segment.header.sequence.is_after(self.expected)
    }

    pub fn fail(&mut self, error: Error) {
        self.end();
        self.error = Some(error);
    }

    /// Stops everything. A program can still read what arrived.
    pub fn end(&mut self) {
        self.state = State::Closed;
        self.acknowledge = Acknowledge::No;
        self.timer = None;
        self.expires = None;
        self.waiting_since = None;
        self.has_changed = true;
    }

    /// Ends the connection and gives what tells the peer so.
    pub fn abort(&mut self) -> Reset {
        self.end();
        Reset {
            local: self.local,
            peer: self.peer,
            sequence: self.current_sequence(),
            acknowledgement: Some(self.expected),
        }
    }

    pub fn receive(&mut self, segment: &Segment<'_>, now: Duration) -> Option<Reset> {
        let answer = if self.state == State::SynSent {
            self.receive_first(segment, now)
        } else {
            self.receive_next(segment, now)
        };
        self.arrange_timer(now);
        answer
    }

    fn receive_first(&mut self, segment: &Segment<'_>, now: Duration) -> Option<Reset> {
        let header = &segment.header;
        let answers_ours = header
            .acknowledgement
            .map(|end| end.is_after(self.initial) && !end.is_after(self.highest));
        if answers_ours == Some(false) {
            return Reset::answer(segment, self.local, self.peer);
        }
        if header.resets {
            if answers_ours == Some(true) {
                self.fail(Error::ConnectionRefused);
            }
            return None;
        }
        if !header.synchronizes {
            return None;
        }
        self.take_peer_start(segment);
        self.acknowledge = Acknowledge::Now;
        if let Some(end) = header.acknowledgement {
            self.become_open(end, now);
            self.receive_data(segment, now)
        } else {
            // Both ends have opened the connection at the same time.
            self.state = State::SynReceived;
            self.next = self.initial;
            self.sample = None;
            None
        }
    }

    fn become_open(&mut self, end: Sequence, now: Duration) {
        let was_lost = self.timing.has_backed_off();
        self.state = State::Established;
        self.unacknowledged = end;
        self.next = self.next.max(end);
        self.must_resend = false;
        self.timer = None;
        self.waiting_since = None;
        self.congestion = Congestion::new(self.segment_size as u32, self.initial, was_lost);
        match self.sample.take() {
            Some((_, sent_at)) => self.timing.measure(now.saturating_sub(sent_at)),
            None => self.timing.be_cautious(),
        }
        self.timing.end_back_off();
        self.has_changed = true;
        self.go_on_closing();
    }

    fn receive_next(&mut self, segment: &Segment<'_>, now: Duration) -> Option<Reset> {
        let header = &segment.header;
        let mut segment = *segment;
        if self.state == State::SynReceived
            && header.synchronizes
            && !header.resets
            && header.sequence == self.peer_initial
        {
            if header.acknowledgement != Some(self.initial.after(1)) {
                // The peer hasn't got our answer.
                if self.challenges.allows(CHALLENGES_PER_SECOND, now) {
                    self.next = self.initial;
                    self.sample = None;
                }
                return None;
            }
            // The answer to our `SYN`, when both ends have begun.
            segment.header.synchronizes = false;
            segment.header.sequence = header.sequence.after(1);
            self.acknowledge = Acknowledge::Now;
        }
        if !self.is_acceptable(&segment) {
            self.refuse(&segment, now);
            return None;
        }
        if header.resets {
            self.receive_reset(header.sequence, now);
            return None;
        }
        if segment.header.synchronizes {
            self.challenge(now);
            return None;
        }
        let end = header.acknowledgement?;
        if self.state == State::SynReceived {
            if !end.is_after(self.unacknowledged) || end.is_after(self.highest) {
                return Reset::answer(&segment, self.local, self.peer);
            }
            self.become_open(end, now);
        }
        // RFC 5961, section 5.2.
        let reach = self.highest.distance_from(self.unacknowledged) + self.largest_window;
        if self.highest.distance_from(end) > reach {
            self.challenge(now);
            return None;
        }
        self.receive_acknowledgement(&segment, end, now);
        self.receive_data(&segment, now)
    }

    /// Whether some of the segment lies in the window. Data is cut to it later.
    fn is_acceptable(&self, segment: &Segment<'_>) -> bool {
        let window = self.announced.distance_from(self.expected);
        let start = segment.header.sequence;
        let length = segment.length();
        if start == self.expected {
            return true;
        }
        if length == 0 {
            // A peer whose data fills the window has this number in its acknowledgements.
            return start.distance_from(self.expected) <= window;
        }
        let last = start.after(length - 1);
        start.distance_from(self.expected) < window || last.distance_from(self.expected) < window
    }

    /// Tells a peer that sends something old or impossible where the connection is.
    fn refuse(&mut self, segment: &Segment<'_>, now: Duration) {
        if segment.header.resets {
            return;
        }
        if self.state == State::TimeWait && segment.header.finishes {
            self.expires = Some(now + CLOSING_TIME);
        }
        if segment.payload.is_empty() && !segment.header.finishes {
            self.challenge(now);
        } else {
            self.acknowledge = Acknowledge::Now;
        }
    }

    fn challenge(&mut self, now: Duration) {
        if self.challenges.allows(CHALLENGES_PER_SECOND, now) {
            self.acknowledge = Acknowledge::Now;
        }
    }

    fn receive_reset(&mut self, sequence: Sequence, now: Duration) {
        if self.state == State::TimeWait {
            return;
        }
        if sequence != self.expected {
            return self.challenge(now);
        }
        if self.state == State::SynReceived {
            return self.fail(Error::ConnectionRefused);
        }
        let is_complete = self.has_ended && self.is_finishing && self.output.length() == 0;
        if is_complete { self.end() } else { self.fail(Error::ConnectionReset) }
    }

    fn receive_acknowledgement(&mut self, segment: &Segment<'_>, end: Sequence, now: Duration) {
        let header = &segment.header;
        let window = u32::from(header.window);
        if self.next == self.unacknowledged {
            // The peer answers, so it only has no room.
            self.waiting_since = None;
        }
        if end.is_after(self.unacknowledged) {
            self.advance(end, now);
        } else if end == self.unacknowledged
            && segment.length() == 0
            && window == self.send_window
            && self.next.is_after(end)
        {
            self.must_resend |= self.congestion.repeat(end, self.highest);
        }
        let (sequence, acknowledgement) = self.window_from;
        let is_newer = sequence.is_before(header.sequence)
            || sequence == header.sequence && !end.is_before(acknowledgement);
        if is_newer && !end.is_before(self.unacknowledged) {
            if self.send_window == 0 && window > 0 && !matches!(self.timer, Some(Timer::Resend(_)))
            {
                self.timer = None;
                self.must_probe = false;
                self.timing.end_back_off();
            }
            self.send_window = window;
            self.largest_window = self.largest_window.max(window);
            self.window_from = (header.sequence, end);
        }
        self.must_resend &= self.highest.is_after(self.unacknowledged);
        if self.finish_end == Some(self.unacknowledged) {
            match self.state {
                State::FinWait1 => self.state = State::FinWait2,
                State::Closing => self.wait_for_late_segments(now),
                State::LastAck => self.end(),
                _ => {}
            }
        }
    }

    /// The peer has got everything before `end`.
    fn advance(&mut self, end: Sequence, now: Duration) {
        let count = end.distance_from(self.unacknowledged);
        self.output.drop_front(count as usize);
        self.unacknowledged = end;
        self.next = self.next.max(end);
        if let Some((sample_end, sent_at)) = self.sample
            && !end.is_before(sample_end)
        {
            self.timing.measure(now.saturating_sub(sent_at));
            self.sample = None;
        }
        self.timing.end_back_off();
        let in_flight = self.highest.distance_from(end);
        self.must_resend = self.congestion.acknowledge(count, end, in_flight);
        self.must_probe = false;
        self.timer = None;
        self.waiting_since = (in_flight > 0).then_some(now);
        if self.is_abandoned() {
            self.expires = Some(now + CLOSING_TIME);
        }
        self.has_changed = true;
    }

    fn receive_data(&mut self, segment: &Segment<'_>, now: Duration) -> Option<Reset> {
        if segment.length() == 0 {
            return None;
        }
        if !matches!(self.state, State::Established | State::FinWait1 | State::FinWait2) {
            self.acknowledge = Acknowledge::Now;
            return None;
        }
        let start = segment.header.sequence.after(u32::from(segment.header.synchronizes));
        let end = start.after(segment.payload.len() as u32);
        if self.is_abandoned() && end.is_after(self.expected) && !segment.payload.is_empty() {
            return Some(self.abort());
        }
        // What came before the expected byte is here already.
        let old =
            if start.is_before(self.expected) { self.expected.distance_from(start) } else { 0 };
        let data = segment.payload.get(old as usize..).unwrap_or_default();
        let offset = start.after(old).distance_from(self.expected);
        let mut limit = self.announced;
        if segment.header.finishes && self.can_finish_at(end) {
            self.finish_at = Some(end);
        }
        if let Some(finish) = self.finish_at {
            limit = finish;
        }
        let room = limit.distance_from(self.expected).saturating_sub(offset);
        let kept = &data[..data.len().min(room as usize)];
        self.take_data(offset as usize, kept, data.len(), now);
        if self.finish_at == Some(self.expected) {
            self.receive_finish(now);
        }
        None
    }

    /// Whether the window has room for the `FIN`, and nothing contradicts it.
    fn can_finish_at(&self, end: Sequence) -> bool {
        let distance = end.distance_from(self.expected);
        self.finish_at.is_none()
            && distance < self.announced.distance_from(self.expected)
            && distance as usize >= self.input.end()
    }

    /// `arrived` is the length of the data before it was cut to the window.
    fn take_data(&mut self, offset: usize, data: &[u8], arrived: usize, now: Duration) {
        let had_gaps = self.input.has_gaps();
        let count = self.input.insert(offset, data).unwrap_or(0);
        self.expected = self.expected.after(count as u32);
        self.has_changed |= count > 0;
        self.unanswered += count;
        self.arriving_size = self.arriving_size.max(data.len());
        let is_in_order = offset == 0 && !had_gaps && count > 0 && count == arrived;
        if !is_in_order || self.unanswered >= 2 * self.arriving_size {
            self.acknowledge = Acknowledge::Now;
        } else if self.acknowledge == Acknowledge::No {
            self.acknowledge = Acknowledge::At(now + ACKNOWLEDGE_DELAY);
        }
    }

    fn receive_finish(&mut self, now: Duration) {
        self.finish_at = None;
        self.has_ended = true;
        self.expected = self.expected.after(1);
        self.acknowledge = Acknowledge::Now;
        self.has_changed = true;
        match self.state {
            State::Established => self.state = State::CloseWait,
            State::FinWait1 => self.state = State::Closing,
            State::FinWait2 => self.wait_for_late_segments(now),
            _ => {}
        }
    }

    fn wait_for_late_segments(&mut self, now: Duration) {
        self.state = State::TimeWait;
        self.timer = None;
        self.waiting_since = None;
        self.expires = Some(now + CLOSING_TIME);
    }

    pub fn is_open(&self) -> Result<bool, Error> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(!self.is_opening()),
        }
    }

    pub fn is_readable(&self) -> bool {
        self.error.is_some()
            || self.input.length() > 0
            || self.has_ended
            || self.state == State::Closed
    }

    pub fn read(
        &mut self,
        limit: usize,
        copy: impl FnOnce(&[u8]) -> Result<(), Error>,
    ) -> Result<Step, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if limit == 0 {
            return Err(Error::InvalidArgument);
        }
        if self.input.length() == 0 {
            return Ok(if self.is_readable() { Step::Ended } else { Step::MustWait });
        }
        let count = self.input.take(limit.min(LARGEST_COPY), copy)?;
        let can_receive =
            matches!(self.state, State::Established | State::FinWait1 | State::FinWait2);
        if can_receive && self.window_end() != self.announced {
            self.acknowledge = Acknowledge::Now;
        }
        Ok(Step::Moved(count))
    }

    /// The end of the window that the next segment announces. A small step isn't worth it, because
    /// the peer would fill it with a small segment.
    pub(super) fn window_end(&self) -> Sequence {
        let end = self.expected.after(self.input.room() as u32);
        if end.distance_from(self.announced) >= WINDOW_STEP { end } else { self.announced }
    }

    pub fn is_writable(&self) -> bool {
        self.error.is_some()
            || self.is_finishing
            || self.state == State::Closed
            || !self.is_opening() && self.output.has_room()
    }

    pub fn write(
        &mut self,
        limit: usize,
        now: Duration,
        copy: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<Step, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.is_finishing || self.state == State::Closed {
            return Err(Error::BrokenPipe);
        }
        if limit == 0 {
            return Err(Error::InvalidArgument);
        }
        if !self.is_writable() {
            return Ok(Step::MustWait);
        }
        let count = self.output.append(limit.min(LARGEST_COPY), copy)?;
        self.arrange_timer(now);
        Ok(Step::Moved(count))
    }

    pub fn shut_down(&mut self, now: Duration) -> Result<(), Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.is_finishing = true;
        self.go_on_closing();
        self.arrange_timer(now);
        self.has_changed = true;
        Ok(())
    }

    fn go_on_closing(&mut self) {
        if self.is_finishing {
            self.state = match self.state {
                State::Established => State::FinWait1,
                State::CloseWait => State::LastAck,
                other => other,
            };
        }
    }

    /// The program gives the connection up. Gives what tells the peer if data is lost.
    pub fn close(&mut self, now: Duration) -> Option<Reset> {
        self.is_held = false;
        match self.state {
            State::Free | State::Closed | State::SynSent => self.end(),
            State::TimeWait => {}
            _ if self.input.length() > 0 => return Some(self.abort()),
            _ => {
                self.is_finishing = true;
                self.go_on_closing();
                self.expires = Some(now + CLOSING_TIME);
                self.arrange_timer(now);
            }
        }
        None
    }
}
