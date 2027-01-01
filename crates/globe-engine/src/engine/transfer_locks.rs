//! Take a consistent snapshot of the participants in a context transfer.

use super::{Inner, MutexGuard, Rejection, ThreadHandle, TryLockError};

impl ThreadHandle {
    /// Another conversation may already be locked. Return the one we couldn't
    /// take so that the caller can release the rest before waiting.
    pub(super) fn try_for_transfer(&self) -> Result<MutexGuard<'_, Inner>, &Self> {
        match self.slot.inner.try_lock() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::Poisoned(error)) => Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => Err(self),
        }
    }
}

pub(super) fn acquire<'a, T>(
    mut take: impl FnMut() -> Result<T, &'a ThreadHandle>,
) -> Result<T, Rejection> {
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
            let held = acquire(|| {
                attempts += 1;
                let result = (|| {
                    let owner = caller.try_for_transfer()?;
                    let from = source.try_for_transfer()?;
                    let to = target.try_for_transfer()?;
                    Ok((owner, from, to))
                })();
                if result.is_err() {
                    drop(reader.take());
                }
                result
            });
            assert!(held.is_ok(), "a brief read prevented the transfer");
            assert_eq!(attempts, 2);
            drop(held);
        }
        engine.shutdown();
    }
}
