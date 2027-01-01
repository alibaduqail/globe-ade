//! Take a consistent snapshot of the participants in a context transfer.

use super::{Inner, MutexGuard, Rejection, ThreadHandle};

impl ThreadHandle {
    /// Another conversation may already be locked. Return the one we couldn't
    /// take so that the caller can release the rest before waiting.
    pub(super) fn try_for_transfer(&self) -> Result<MutexGuard<'_, Inner>, &Self> {
        self.slot.inner.try_lock().map_err(|_| self)
    }
}

/// Verify any reviewed files outside the locks. Only take guards in `take`.
/// The caller checks permissions and conversation content under those guards.
/// No prompt, confirmation or write is repeated.
pub(super) fn acquire<'a, T>(
    verify: impl Fn() -> Result<(), Rejection>,
    mut take: impl FnMut() -> Result<T, &'a ThreadHandle>,
) -> Result<T, Rejection> {
    verify()?;
    // A reader or save acknowledgement may be finishing on any of the three
    // threads. On failure, take has dropped every guard. Wait for just the
    // contested thread, then start over. Sustained contention still says Busy.
    for _ in 0..3 {
        match take() {
            Ok(guards) => return Ok(guards),
            Err(busy) => {
                drop(busy.lock());
                verify()?;
            }
        }
    }
    take().map_err(|_| Rejection::Busy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, history::Record};

    #[test]
    fn a_status_read_does_not_cost_a_transfer_its_review() {
        let engine = Engine::new(None);
        let make = || engine.adopt(Record::new("/project".into()), Default::default());
        let (caller, source, target) = (make(), make(), make());
        for reading in [&caller, &source, &target] {
            // End a concurrent read exactly when the transfer encounters it.
            let mut reader = Some(reading.lock());
            let mut attempts = 0;
            let together = || {
                Ok((
                    caller.try_for_transfer()?,
                    source.try_for_transfer()?,
                    target.try_for_transfer()?,
                ))
            };
            let held = acquire(
                || Ok(()),
                || {
                    attempts += 1;
                    together().inspect_err(|_| drop(reader.take()))
                },
            );
            assert!(held.is_ok(), "a brief read prevented the transfer");
            assert_eq!(attempts, 2);
            drop(held);
        }
        engine.shutdown();
    }

    #[test]
    fn continued_contention_still_refuses_the_transfer() {
        let engine = Engine::new(None);
        let target = engine.adopt(Record::new("/project".into()), Default::default());
        let mut attempts = 0;
        let result = acquire(
            || Ok(()),
            || {
                attempts += 1;
                assert!(attempts <= 4);
                let _reader = target.lock();
                target.try_for_transfer().map(drop)
            },
        );
        assert_eq!(result, Err(Rejection::Busy));
        engine.shutdown();
    }

    #[test]
    fn a_checkout_that_changes_while_waiting_requires_another_review() {
        let engine = Engine::new(None);
        let source = engine.adopt(Record::new("/project".into()), Default::default());
        let mut reader = Some(source.lock());
        let unchanged = std::cell::Cell::new(true);
        let result = acquire(
            || {
                unchanged
                    .get()
                    .then_some(())
                    .ok_or(Rejection::SettingsChanged)
            },
            || {
                source.try_for_transfer().map(drop).inspect_err(|_| {
                    unchanged.set(false);
                    drop(reader.take());
                })
            },
        );
        assert_eq!(result, Err(Rejection::SettingsChanged));
        engine.shutdown();
    }
}
