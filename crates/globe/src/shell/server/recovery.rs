//! Recovery replaces the whole connection. A replacement cannot take input
//! until both its identity and its fresh shell have arrived.
use super::{Link, Server};
use gpui::{Context, Task, Window};
use std::time::{Duration, Instant};
use t3_client::Recovery;

enum Attempt {
    Waiting { session: Recovery, _timer: Task<()> },
    Connecting(Link),
    Paused(Recovery),
}

#[derive(Default)]
pub(super) struct Retry {
    attempt: Option<Attempt>,
    failures: u32,
    connected_at: Option<Instant>,
}

impl Retry {
    pub(super) fn opening(&self) -> bool {
        matches!(self.attempt, Some(Attempt::Connecting(_)))
    }

    pub(super) fn active(&self) -> bool {
        self.attempt.is_some()
    }

    pub(super) fn waiting(&self) -> bool {
        matches!(self.attempt, Some(Attempt::Waiting { .. }))
    }

    pub(super) fn take_link(&mut self) -> Option<Link> {
        match self.attempt.take() {
            Some(Attempt::Connecting(link)) => Some(link),
            _ => None,
        }
    }

    pub(super) fn park(&mut self) -> Option<Recovery> {
        match self.attempt.take()? {
            Attempt::Waiting { session, .. } | Attempt::Paused(session) => Some(session),
            Attempt::Connecting(link) => link.client.park(),
        }
    }

    pub(super) fn connected(&mut self) {
        self.connected_at.get_or_insert_with(Instant::now);
    }
}

impl Server {
    pub(super) fn connection_ended(&mut self, error: t3_client::Error) {
        self.problem = Some(if self.ssh.take().is_some() {
            format!("{error} Open SSH connections in Settings to start a new session.")
        } else {
            error.to_string()
        });
    }

    pub(super) fn schedule_retry(
        &mut self,
        retry: Recovery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .retry
            .connected_at
            .take()
            .is_some_and(|since| since.elapsed() >= Duration::from_secs(30))
        {
            self.retry.failures = 0;
        }
        if self.retry.failures >= 6 {
            self.retry.attempt = Some(Attempt::Paused(retry));
            return;
        }
        let base = 500_u64 << self.retry.failures;
        let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) * base / 512;
        self.retry.failures += 1;
        let timer = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(base + jitter))
                .await;
            let _ = this.update_in(cx, |server, window, cx| {
                server.retry_now(window, cx);
            });
        });
        self.retry.attempt = Some(Attempt::Waiting {
            session: retry,
            _timer: timer,
        });
    }

    pub(super) fn retry_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.link.is_some() || self.retry.opening() {
            return;
        }
        let session = match self.retry.attempt.take() {
            Some(Attempt::Waiting { session, .. }) => session,
            Some(Attempt::Paused(session)) => {
                self.retry.failures = 0;
                session
            }
            _ => return,
        };
        match session.reconnect() {
            Ok(client) => {
                self.retry.attempt = Some(Attempt::Connecting(Self::reader(client, window, cx)));
            }
            Err(error) => self.connection_ended(error),
        }
        cx.notify();
    }
}
