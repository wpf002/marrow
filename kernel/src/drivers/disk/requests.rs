//! The requests of one device: which are waiting, which the device has, and how they ended.

use crate::drivers::block::BlockError;
use crate::time::Instant;
use core::time::Duration;

pub const MOST_SLOTS: usize = 16;
/// A device that lets this many time limits pass without one answer in between is given up.
const MOST_SILENCES: u32 = 4;

/// The part of a driver that hands commands to the device and learns of their end. Nothing here may
/// wait.
pub trait RequestTarget {
    type Command: Copy + Send;

    /// How many commands the device can have at once, at least one.
    fn most_active(&self) -> usize;

    /// Only called for a slot whose last command has ended, and with fewer than
    /// [`Self::most_active`] others under way.
    fn start(&mut self, slot: usize, command: &Self::Command);

    /// Returns the next thing that the device has reported, if there is any.
    fn poll(&mut self) -> Option<Event>;

    /// False if the device says that it can't go on, or is gone.
    fn is_alive(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The device has ended the command and doesn't use the slot any more. An error has its status.
    Finished { slot: usize, result: Result<(), u32> },
    /// The command failed with this status, and the device does nothing more until it is recovered.
    Stopped { slot: usize, status: u32 },
    /// As above, but what went wrong is the way to the device, so the command can be repeated.
    Disturbed { slot: usize, status: u32 },
    /// The device was connected again, or another one was. It does nothing until it is recovered.
    Reconnected,
    /// The device reported the end of a command that it doesn't have.
    Stray(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Answered(Result<(), BlockError>),
    /// The device was reset before it answered. Has an error if this request was the reason.
    Interrupted(Option<BlockError>),
}

/// Why a device must be recovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Command { slot: usize, status: u32 },
    Disturbed { slot: usize, status: u32 },
    Reconnected,
    Silent,
    Dead,
}

/// How a device was made ready again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// It was there all the time and only had to be told to go on.
    Resumed,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submission {
    Accepted,
    /// The device is being recovered. The caller must try again.
    NotNow,
    Refused,
}

#[derive(Clone, Copy)]
enum Request<Command> {
    Idle,
    /// Those with lower tickets come first.
    Queued {
        ticket: u64,
        command: Command,
        time_limit: Duration,
    },
    Active {
        deadline: Instant,
    },
    Ended(Outcome),
}

enum Phase<Target> {
    Working(Target),
    /// The thread that recovers the device has the target meanwhile.
    Recovering {
        since: Instant,
    },
    Failed,
}

pub struct RequestTable<Target: RequestTarget> {
    phase: Phase<Target>,
    requests: [Request<Target::Command>; MOST_SLOTS],
    next_ticket: u64,
    fault: Option<Fault>,
    silences: u32,
    resets: u32,
    stray: Option<u32>,
}

impl<Target: RequestTarget> RequestTable<Target> {
    pub fn new(target: Target) -> Self {
        Self {
            phase: Phase::Working(target),
            requests: [Request::Idle; MOST_SLOTS],
            next_ticket: 0,
            fault: None,
            silences: 0,
            resets: 0,
            stray: None,
        }
    }

    pub fn has_failed(&self) -> bool {
        matches!(self.phase, Phase::Failed)
    }

    /// How often the device was reset. Each time it may have been without power or have restarted by
    /// itself, and so have lost what was in its cache.
    pub fn resets(&self) -> u32 {
        self.resets
    }

    /// The time limit counts from when the device gets the command.
    pub fn submit(
        &mut self,
        slot: usize,
        command: Target::Command,
        time_limit: Duration,
        now: Instant,
    ) -> Submission {
        match self.phase {
            Phase::Working(_) => {}
            Phase::Recovering { .. } => return Submission::NotNow,
            Phase::Failed => return Submission::Refused,
        }
        self.requests[slot] = Request::Queued { ticket: self.next_ticket, command, time_limit };
        self.next_ticket += 1;
        self.start_queued(now);
        Submission::Accepted
    }

    /// Takes in what the device has reported and gives it what is queued. Returns true if a request
    /// other than that in `own_slot` has ended.
    pub fn advance(&mut self, own_slot: usize, now: Instant) -> bool {
        let mut others_ended = false;
        // A device that reports without end gets no more attention than one with full queues.
        for _ in 0..2 * MOST_SLOTS {
            let Phase::Working(target) = &mut self.phase else { break };
            if self.fault.is_some() {
                break;
            }
            match target.poll() {
                None => break,
                Some(Event::Finished { slot, result }) => {
                    let Some(request @ Request::Active { .. }) = self.requests.get_mut(slot) else {
                        self.stray = Some(slot as u32);
                        continue;
                    };
                    *request =
                        Request::Ended(Outcome::Answered(result.map_err(BlockError::Device)));
                    self.silences = 0;
                    others_ended |= slot != own_slot;
                }
                Some(Event::Stopped { slot, status }) => {
                    self.fault = Some(Fault::Command { slot, status });
                    self.silences = 0;
                }
                Some(Event::Disturbed { slot, status }) => {
                    self.fault = Some(Fault::Disturbed { slot, status });
                }
                Some(Event::Reconnected) => self.fault = Some(Fault::Reconnected),
                Some(Event::Stray(id)) => self.stray = Some(id),
            }
        }
        self.start_queued(now);
        others_ended
    }

    fn start_queued(&mut self, now: Instant) {
        let Phase::Working(target) = &mut self.phase else { return };
        if self.fault.is_some() {
            return;
        }
        let is_active = |request: &&Request<_>| matches!(request, Request::Active { .. });
        let mut active = self.requests.iter().filter(is_active).count();
        while active < target.most_active() {
            let queued = self.requests.iter().enumerate().filter_map(|(slot, request)| {
                let Request::Queued { ticket, command, time_limit } = request else { return None };
                Some((*ticket, slot, *command, *time_limit))
            });
            let Some((_, slot, command, time_limit)) = queued.min_by_key(|(ticket, ..)| *ticket)
            else {
                return;
            };
            self.requests[slot] = Request::Active { deadline: now + time_limit };
            target.start(slot, &command);
            active += 1;
        }
    }

    pub fn take_outcome(&mut self, slot: usize) -> Option<Outcome> {
        let Request::Ended(outcome) = self.requests[slot] else { return None };
        self.requests[slot] = Request::Idle;
        Some(outcome)
    }

    /// What the device reported about a command that it doesn't have, once.
    pub fn take_stray(&mut self) -> Option<u32> {
        self.stray.take()
    }

    pub fn check_device(&mut self) {
        if let Phase::Working(target) = &self.phase
            && self.fault.is_none()
            && !target.is_alive()
        {
            self.fault = Some(Fault::Dead);
        }
    }

    pub fn needs_recovery(&self, now: Instant) -> bool {
        self.current_fault(now).is_some()
    }

    fn current_fault(&self, now: Instant) -> Option<Fault> {
        let Phase::Working(_) = self.phase else { return None };
        let is_overdue = |request: &Request<_>| matches!(request, Request::Active { deadline } if *deadline <= now);
        let silence = || self.requests.iter().any(is_overdue).then_some(Fault::Silent);
        self.fault.or_else(silence)
    }

    /// Hands out the target if it needs to be recovered and no other thread is at it. The caller
    /// must call [`Self::end_recovery`].
    pub fn begin_recovery(&mut self, now: Instant) -> Option<(Target, Fault)> {
        let fault = self.current_fault(now)?;
        match fault {
            Fault::Command { .. } | Fault::Disturbed { .. } => {}
            Fault::Silent | Fault::Dead | Fault::Reconnected => self.silences += 1,
        }
        self.fault = Some(fault);
        match core::mem::replace(&mut self.phase, Phase::Recovering { since: now }) {
            Phase::Working(target) => Some((target, fault)),
            Phase::Recovering { .. } | Phase::Failed => {
                unreachable!("only a working device has a fault")
            }
        }
    }

    /// True if the device has been recovered too often to try it again.
    pub fn is_hopeless(&self) -> bool {
        self.silences >= MOST_SILENCES
    }

    /// Ends the requests that the device had. A recovered target doesn't use their slots any more.
    /// Without one, all requests fail, and all later ones will.
    pub fn end_recovery(&mut self, recovered: Option<(Target, Recovery)>, now: Instant) {
        let Phase::Recovering { since } = self.phase else {
            unreachable!("only a recovery that has begun can end");
        };
        let fault = self.fault.take();
        let has_failed = recovered.is_none();
        for (slot, request) in self.requests.iter_mut().enumerate() {
            let outcome = match (&*request, fault) {
                (Request::Idle | Request::Ended(_), _) => continue,
                (Request::Active { .. }, Some(Fault::Command { slot: failed, status }))
                    if failed == slot =>
                {
                    Outcome::Answered(Err(BlockError::Device(status)))
                }
                _ if has_failed => Outcome::Answered(Err(BlockError::Unavailable)),
                (Request::Queued { .. }, _) => continue,
                (Request::Active { .. }, Some(Fault::Disturbed { slot: failed, status }))
                    if failed == slot =>
                {
                    Outcome::Interrupted(Some(BlockError::Device(status)))
                }
                (Request::Active { deadline }, Some(Fault::Silent)) if *deadline <= since => {
                    Outcome::Interrupted(Some(BlockError::TimedOut))
                }
                (Request::Active { .. }, _) => Outcome::Interrupted(None),
            };
            *request = Request::Ended(outcome);
        }
        self.phase = match recovered {
            None => Phase::Failed,
            Some((target, recovery)) => {
                // Comes before the device gets another command, whose success would hide it.
                self.resets += u32::from(recovery == Recovery::Reset);
                Phase::Working(target)
            }
        };
        self.start_queued(now);
    }
}

#[cfg(test)]
mod tests;
