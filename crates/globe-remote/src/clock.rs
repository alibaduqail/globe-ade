//! The time, which a test can move forward instead of waiting.

use async_io::Timer;
use futures_lite::FutureExt;
use std::{
    sync::{Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

pub(crate) struct Clock(Mutex<Moved>);

struct Moved {
    by: Duration,
    /// Replaced each time the clock moves, which closes the old one and so
    /// wakes whoever sleeps on it.
    signal: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

impl Default for Clock {
    fn default() -> Self {
        Self(Mutex::new(Moved {
            by: Duration::ZERO,
            signal: async_channel::bounded(1),
        }))
    }
}

impl Clock {
    fn moved(&self) -> std::sync::MutexGuard<'_, Moved> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn now(&self) -> Instant {
        Instant::now() + self.moved().by
    }

    pub fn wall(&self) -> SystemTime {
        SystemTime::now() + self.moved().by
    }

    /// Milliseconds since 1970, as saved files hold them.
    pub fn millis(&self) -> u64 {
        globe_engine::history::millis(self.wall())
    }

    /// Returns once [`Clock::now`] has reached `deadline`.
    pub async fn until(&self, deadline: Instant) {
        loop {
            let (left, signal) = {
                let moved = self.moved();
                let now = Instant::now() + moved.by;
                (
                    deadline.saturating_duration_since(now),
                    moved.signal.1.clone(),
                )
            };
            if left.is_zero() {
                return;
            }
            async {
                Timer::after(left).await;
            }
            .or(async {
                let _ = signal.recv().await;
            })
            .await;
        }
    }

    #[cfg(feature = "test-support")]
    pub fn advance(&self, by: Duration) {
        let mut moved = self.moved();
        moved.by += by;
        moved.signal = async_channel::bounded(1);
    }
}
