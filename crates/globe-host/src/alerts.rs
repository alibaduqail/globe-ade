//! Alerts on their way to the user's phones. The boards put them in, and Globe
//! Connect takes them out one at a time.

use globe_connect::{alert::Alert, relay::now};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// An update that is older than this is no news any more, in milliseconds.
const STALE: u64 = 10 * 60 * 1000;

pub struct Alerts {
    /// Whether an agent needs the user, and what the phones show.
    waiting: Mutex<Vec<(bool, Alert)>>,
    changed: async_channel::Sender<()>,
    changes: async_channel::Receiver<()>,
    /// Hears of each alert that is over: the phones have it, none wants it, or
    /// it came to nothing.
    over: Box<dyn Fn(Alert) + Send + Sync>,
}

impl Alerts {
    pub(crate) fn new(over: impl Fn(Alert) + Send + Sync + 'static) -> Self {
        let (changed, changes) = async_channel::bounded(1);
        Self {
            waiting: Mutex::default(),
            changed,
            changes,
            over: Box::new(over),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(bool, Alert)>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn put(&self, needed: bool, alert: Alert) {
        self.lock().push((needed, alert));
        let _ = self.changed.try_send(());
    }

    /// Returns once something was put in.
    pub(crate) async fn changed(&self) {
        let _ = self.changes.recv().await;
    }

    /// Keeps those that `wanted` returns true for. The others are over.
    pub(crate) fn keep(&self, mut wanted: impl FnMut(bool, &Alert) -> bool) {
        let mut waiting = self.lock();
        let dropped = waiting.extract_if(.., |(needed, alert)| !wanted(*needed, alert));
        let dropped: Vec<_> = dropped.collect();
        drop(waiting);
        for (_, alert) in dropped {
            (self.over)(alert);
        }
    }

    /// The one to send now: the oldest that needs the user, or else the oldest.
    pub(crate) fn next(&self) -> Option<(bool, Alert)> {
        self.keep(|needed, alert| needed || now().saturating_sub(alert.at) < STALE);
        let waiting = self.lock();
        let first = waiting.iter().min_by_key(|(needed, one)| (!needed, one.at));
        first.cloned()
    }

    pub(crate) fn done(&self, sent: &Alert) {
        self.keep(|_, alert| alert != sent);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Alert, Alerts, STALE, now};
    use std::sync::mpsc;

    fn alert(at: u64, entry: u64) -> Alert {
        Alert {
            at,
            space: "space".into(),
            entry: Some(entry),
            task: None,
            thread: None,
            title: String::new(),
            text: String::new(),
        }
    }

    #[test]
    fn who_needs_the_user_goes_first_and_old_updates_go_nowhere() {
        let (over, heard) = mpsc::channel();
        let alerts = Alerts::new(move |alert| over.send(alert.entry.unwrap()).unwrap());
        let long_ago = now() - 2 * STALE;
        alerts.put(false, alert(long_ago, 1));
        alerts.put(false, alert(now(), 2));
        alerts.put(true, alert(long_ago, 3));
        let next = || {
            let (_, alert) = alerts.next()?;
            alerts.done(&alert);
            alert.entry
        };
        assert_eq!([next(), next(), next()], [Some(3), Some(2), None]);
        assert_eq!(heard.try_iter().collect::<Vec<_>>(), [1, 3, 2]);
    }
}
