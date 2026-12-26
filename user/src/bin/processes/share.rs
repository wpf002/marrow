//! How much of the CPU a program gets that computes.

use crate::program::{NONE, start};
use core::time::Duration;
use user::process::terminate;
use user::system;

#[derive(Clone, Copy, Debug)]
pub struct Share {
    pub percent: u64,
    /// The longest time in which this program didn't run.
    pub longest_gap: Duration,
}

/// Reads the clock without pause for that long. A step longer than this one takes means that others
/// ran.
pub fn cpu_share(duration: Duration) -> Share {
    const OWN_STEP: Duration = Duration::from_micros(500);
    let begin = system::clock();
    let mut now = begin;
    let mut own = Duration::ZERO;
    let mut longest_gap = Duration::ZERO;
    while now - begin < duration {
        let next = system::clock();
        let step = next - now;
        if step <= OWN_STEP {
            own += step;
        } else {
            longest_gap = longest_gap.max(step);
        }
        now = next;
    }
    let percent = (own.as_nanos() * 100 / (now - begin).as_nanos()) as u64;
    Share { percent, longest_gap }
}

/// Measures beside a program that produces output without pause. The machine that runs the test can
/// have pauses of its own, so the best of several times counts.
pub fn beside(role: &str) {
    const ROUNDS: usize = 5;
    const ROUND: Duration = Duration::from_secs(2);
    const LEAST_PERCENT: u64 = 45;
    const LONGEST_GAP: Duration = Duration::from_millis(40);
    let child = start(&[role], if role == "log" { [NONE; 3] } else { [0, 1, 2] });
    system::sleep(Duration::from_millis(500));
    let rounds = [(); ROUNDS].map(|()| cpu_share(ROUND));
    terminate(child).expect("it is a child");
    let is_fair =
        |share: &Share| share.percent >= LEAST_PERCENT && share.longest_gap <= LONGEST_GAP;
    for Share { percent, longest_gap } in rounds {
        user::log!("beside {role}: {percent} % and a gap of {longest_gap:?}");
    }
    assert!(rounds.iter().any(is_fair), "a program doesn't get its share beside {role}");
}
