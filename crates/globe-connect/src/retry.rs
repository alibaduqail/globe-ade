//! When to try the relay again: the rules of `mobile/src/connection.ts`.

use crate::bytes::random;
use std::time::{Duration, Instant, SystemTime};

/// The first try after a connection was lost.
const LOST: Duration = Duration::from_millis(250);
const FIRST: Duration = Duration::from_secs(1);
/// The longest that this computer waits. Something that will not mend by itself
/// is looked at this often.
pub const LONGEST: Duration = Duration::from_secs(300);
/// A connection that held this long was a good one.
const STABLE: Duration = Duration::from_secs(30);
/// How often to look whether the computer slept. A timer stands still meanwhile.
pub const LOOK: Duration = Duration::from_secs(5);
/// More than a clock is ever set by.
const SLEPT: Duration = Duration::from_secs(10);

/// How long to wait before the next try.
#[derive(Default)]
pub struct Backoff {
    rung: u32,
    quick_used: bool,
}

impl Backoff {
    /// After a connection that held for `held`, or one that never opened.
    pub fn after(&mut self, held: Option<Duration>) -> Duration {
        // Without randomness it waits a little longer than others.
        let spread = random().map_or(255, |bytes| bytes[0]);
        self.wait(held, f64::from(spread) / 256.0)
    }

    fn wait(&mut self, held: Option<Duration>, spread: f64) -> Duration {
        if held.is_some_and(|held| held >= STABLE) {
            *self = Self::default();
        }
        if held.is_some() && !self.quick_used {
            self.quick_used = true;
            return LOST;
        }
        self.rung = (self.rung + 1).min(16);
        let ceiling = LONGEST.min(FIRST * 2_u32.pow(self.rung));
        (ceiling / 2).mul_f64(1.0 + spread)
    }
}

/// Notices that the computer slept: the time of day went on, and the clock that
/// timers use did not.
pub struct Awake {
    clock: Instant,
    day: SystemTime,
}

impl Awake {
    pub fn new() -> Self {
        Self {
            clock: Instant::now(),
            day: SystemTime::now(),
        }
    }

    /// Whether it slept since the last look.
    pub fn slept(&mut self) -> bool {
        let next = Self::new();
        let day = next.day.duration_since(self.day).unwrap_or_default();
        let slept = day.saturating_sub(next.clock - self.clock) > SLEPT;
        *self = next;
        slept
    }
}

impl Default for Awake {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_waits_as_the_phone_does() {
        let mut backoff = Backoff::default();
        let mut wait = |held: Option<u64>, spread| {
            let held = held.map(Duration::from_secs);
            backoff.wait(held, spread).as_millis()
        };
        // A lost connection comes back at once, one time.
        assert_eq!(wait(Some(5), 0.0), 250);
        assert_eq!(wait(Some(5), 0.0), 1000);
        assert_eq!(wait(None, 0.5), 3000);
        assert_eq!(wait(None, 0.0), 4000);
        // One that held for 30 seconds starts over.
        assert_eq!(wait(Some(30), 0.0), 250);
        for _ in 0..40 {
            assert!(wait(None, 0.99) <= 300_000);
        }
        assert_eq!(wait(None, 0.0), 150_000);
    }

    #[test]
    fn a_sleep_shows_once() {
        let mut awake = Awake::new();
        assert!(!awake.slept());
        awake.day -= Duration::from_secs(60);
        assert!(awake.slept());
        assert!(!awake.slept());
        // A clock set back is no sleep.
        awake.day += Duration::from_secs(3600);
        assert!(!awake.slept());
    }
}
