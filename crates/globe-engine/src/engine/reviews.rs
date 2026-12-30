//! Watch reads are bounded and run off the host loop. The watch ID changes on
//! restart by the user, so a previous read cannot satisfy its replacement.
use super::{By, Engine, Inner, Slot, ThreadHandle, Uuid, Weak, lock};
use crate::{history::Delivered, links::Item, thread::State};
use globe_core::git::github;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(120);
const CONCURRENCY: usize = 3;

#[derive(Default)]
pub(super) struct Reviews {
    watches: HashMap<String, Watch>,
    running: usize,
    closed: bool,
}

struct Watch {
    owner: Weak<Slot>,
    next: Option<Instant>,
}

impl Reviews {
    fn next(&mut self, now: Instant) -> Option<(String, Arc<Slot>)> {
        if self.closed || self.running >= CONCURRENCY {
            return None;
        }
        self.watches.retain(|_, w| w.owner.strong_count() > 0);
        let (id, watch) = self
            .watches
            .iter_mut()
            .filter(|(_, w)| w.next.is_some_and(|when| when <= now))
            .min_by_key(|(_, w)| w.next)?;
        let slot = watch.owner.upgrade()?;
        watch.next = None;
        self.running += 1;
        Some((id.clone(), slot))
    }

    fn finish(&mut self, id: &str, now: Instant) {
        self.running -= 1;
        if let Some(watch) = self.watches.get_mut(id) {
            watch.next = Some(now + INTERVAL);
        }
    }
}

struct Check {
    root: PathBuf,
    number: u64,
    repo: String,
}

impl Engine {
    pub fn poll_reviews(&self) -> bool {
        let job = {
            let mut queue = lock(&self.0.reviews);
            if queue.closed || queue.watches.is_empty() {
                return false;
            }
            queue.next(Instant::now())
        };
        if let Some((id, slot)) = job {
            let handle = self.handle(slot);
            thread::spawn(move || {
                handle.check_review(&id);
                lock(&handle.engine.0.reviews).finish(&id, Instant::now());
            });
        }
        true
    }

    pub(super) fn seal_reviews(&self) {
        let mut queue = lock(&self.0.reviews);
        queue.closed = true;
        queue.watches.clear();
    }
}

impl ThreadHandle {
    pub(super) fn update_reviews(&self, inner: &mut Inner) {
        let active = &mut inner.thread;
        if !inner.closed {
            let news = active.take_reviews();
            if !news.is_empty()
                && !matches!(
                    active.state(),
                    State::Stopped | State::CutOff | State::Failed | State::Error
                )
            {
                // The only data interpolated into an automatic prompt is an integer
                // and a fixed signal. Review content is untrusted, even on this repo.
                let mut text = String::from(
                    "Pull request update. Check the current state before taking action.",
                );
                for (number, event, watching) in news {
                    text.push_str(&format!("\n#{number} — {}", event.notice()));
                    if !watching {
                        text.push_str(" (watch ended)");
                    }
                }
                let delivery = (Uuid::new_v4().to_string(), Delivered::Prompt);
                if active
                    .submit_as(&self.engine.catalog(), text.clone().into(), Some(delivery))
                    .is_ok()
                {
                    inner.theirs = Some(text);
                }
            }
        }
        let watching = !inner.closed && active.watching();
        if !watching && !inner.reviewing {
            return;
        }
        inner.reviewing = watching;
        let mut queue = lock(&self.engine.0.reviews);
        if queue.closed {
            return;
        }
        let owner = Arc::downgrade(&self.slot);
        queue.watches.retain(|id, w| {
            !w.owner.ptr_eq(&owner)
                || (watching && active.links().iter().any(|i| i.watch_id() == Some(id)))
        });
        if watching {
            for id in active.links().iter().filter_map(Item::watch_id) {
                if !queue.watches.contains_key(id) {
                    queue.watches.insert(
                        id.to_owned(),
                        Watch {
                            owner: owner.clone(),
                            next: Some(Instant::now()),
                        },
                    );
                }
            }
        }
    }

    fn check_review(&self, id: &str) {
        let Some(check) = self.read(|t| {
            let item = t.links().iter().find(|i| i.watch_id() == Some(id))?;
            Some(Check {
                root: t.working_directory(),
                number: item.number,
                repo: item.repository.clone(),
            })
        }) else {
            return;
        };
        let result = match github::origin_name(&check.root) {
            Ok(repo) if repo.eq_ignore_ascii_case(&check.repo) => {
                Some(github::watch_status(&check.root, check.number).map_err(|_| ()))
            }
            Ok(_) => None,
            Err(_) => Some(Err(())),
        };
        self.act(By::Engine, |inner| {
            if !inner.closed && !lock(&self.engine.0.reviews).closed {
                inner.thread.review_result(id, result);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{history::Record, links::Edit, thread::Action};
    const PR: &str = "https://github.com/owner/project/pull/19";
    #[test]
    fn host_polls_at_most_once_per_interval_and_stop_discards_an_inflight_read() {
        let engine = Engine::new(None);
        let handle = engine.adopt(Record::new("/example".into()), Default::default());
        handle
            .desk(Action::Links(Box::new(Edit::Watch {
                url: PR.into(),
                until_merged: None,
            })))
            .unwrap();
        let now = Instant::now();
        let reviews = &engine.0.reviews;
        let (id, _) = lock(reviews).next(now).unwrap();
        assert!(lock(reviews).next(now + INTERVAL).is_none());
        lock(reviews).finish(&id, now);
        assert!(
            lock(reviews)
                .next(now + INTERVAL - Duration::from_millis(1))
                .is_none()
        );
        assert!(lock(reviews).next(now + INTERVAL).is_some());
        handle.desk(Action::Stop).unwrap();
        lock(reviews).finish(&id, now);
        assert!(!engine.poll_reviews());
        assert!(lock(reviews).watches.is_empty());
        engine.drain();
    }
}
