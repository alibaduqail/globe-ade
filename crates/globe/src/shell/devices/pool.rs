//! The Devices panel's Simlock pool. Only the owner's presses list, lease,
//! photograph or return a device, and Globe only ever ends leases it opened.
use super::simlock::{Client, GONE, Listing, Offer, Renewal, Shared};
use super::{Screen, Session, Shell};
use crate::{
    pictures,
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const MOST_LEASES: usize = 2;
const RENEW_EVERY: Duration = Duration::from_secs(2 * 60);
/// Renewals before a lease is returned, which is an hour.
const MOST_RENEWALS: u32 = 30;
const QUIT_SECONDS: u64 = 3;

#[derive(Default)]
pub(super) struct Pool {
    /// The gateway the shown offers came from.
    client: Option<Client>,
    offers: Vec<Offer>,
    held: Vec<Held>,
    /// One request at a time, so presses cannot pile up leases.
    job: Option<Job>,
    message: Option<Result<&'static str, &'static str>>,
    #[cfg(test)]
    pub fixture: Option<Client>,
}

struct Held {
    lease: Shared,
    _renewal: Task<()>,
}

struct Job {
    doing: &'static str,
    cancel: Arc<AtomicBool>,
}

impl Session {
    pub(super) fn clear_pool_shot(&mut self, cx: &mut App) {
        if let Some((_, shot)) = self.pool_shot.take() {
            cx.drop_image(shot.image, None);
        }
    }
}

impl Pool {
    fn lease(&self, session: &str) -> Option<Shared> {
        self.held
            .iter()
            .find(|held| held.lease.session == session)
            .map(|held| held.lease.clone())
    }

    fn forget(&mut self, session: &str) {
        self.held.retain(|held| held.lease.session != session);
    }
}

impl Shell {
    /// Runs one pool request off the UI thread. The job is never dropped, so a
    /// lease that opens after the panel closed is still listed and can be returned.
    fn pool_job<T: Send + 'static>(
        &mut self,
        doing: &'static str,
        work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.devices.pool.job.is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        self.devices.pool.job = Some(Job { doing, cancel });
        self.devices.pool.message = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { work(&stop) }).await;
            let _ = this.update(cx, |shell, cx| {
                shell.devices.pool.job = None;
                done(shell, result, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn find_pool_devices(&mut self, cx: &mut Context<Self>) {
        let roots: Vec<_> = self
            .spaces
            .iter()
            .map(|space| space.project.root.clone())
            .collect();
        #[cfg(test)]
        let fixture = self.devices.pool.fixture.clone();
        self.pool_job(
            "Asking the pool…",
            move |cancel: &AtomicBool| -> Result<(Client, Listing), &'static str> {
                #[cfg(test)]
                let client = fixture.map_or_else(|| Client::locate(&roots), Ok)?;
                #[cfg(not(test))]
                let client = Client::locate(&roots)?;
                let listing = client.list(cancel)?;
                Ok((client, listing))
            },
            |shell, result: Result<_, &'static str>, _| {
                let pool = &mut shell.devices.pool;
                match result {
                    Ok((client, listing)) => {
                        pool.message = listing.partial.map(Err);
                        pool.offers = listing.offers;
                        pool.client = Some(client);
                    }
                    Err(why) => {
                        pool.offers.clear();
                        pool.client = None;
                        pool.message = Some(Err(why));
                    }
                }
            },
            cx,
        );
    }

    /// `shown` is what the button said when pressed: the gateway and the device.
    fn lease_pool_device(&mut self, shown: &(String, String), cx: &mut Context<Self>) {
        let pool = &mut self.devices.pool;
        if pool.job.is_some() || self.devices.session.is_none() {
            return;
        }
        let found = pool
            .client
            .as_ref()
            .filter(|client| client.gateway.address() == shown.0)
            .zip(pool.offers.iter().find(|offer| offer.id() == shown.1));
        let Some((client, offer)) = found else {
            pool.message = Some(Err(GONE));
            cx.notify();
            return;
        };
        if pool.held.len() >= MOST_LEASES {
            return;
        }
        let (client, offer) = (client.clone(), offer.clone());
        self.pool_job(
            "Leasing a device. A busy pool can take a few minutes…",
            move |cancel| client.lease(&offer, cancel).map(Arc::new),
            |shell, result, cx| match result {
                Ok(lease) => shell.hold_lease(lease, cx),
                Err(why) => {
                    if why == GONE {
                        shell.devices.pool.offers.clear();
                    }
                    shell.devices.pool.message = Some(Err(why));
                }
            },
            cx,
        );
    }

    fn hold_lease(&mut self, lease: Shared, cx: &mut Context<Self>) {
        let renewing = lease.clone();
        let renewal = cx.spawn(async move |this, cx| {
            for _ in 1..MOST_RENEWALS {
                cx.background_executor().timer(RENEW_EVERY).await;
                let lease = renewing.clone();
                let result = cx.background_spawn(async move { lease.renew() }).await;
                let Ok(true) = this.update(cx, |shell, cx| {
                    let pool = &mut shell.devices.pool;
                    match result {
                        Ok(Renewal::Kept) => return true,
                        Ok(Renewal::Ended) => {
                            pool.message = Some(Ok("Simlock ended a pool lease."));
                        }
                        Err(why) => pool.message = Some(Err(why)),
                    }
                    cx.notify();
                    if result == Ok(Renewal::Ended) {
                        pool.forget(&renewing.session);
                        false
                    } else {
                        true
                    }
                }) else {
                    return;
                };
            }
            cx.background_executor().timer(RENEW_EVERY).await;
            // One attempt. If it fails, the lease stays listed and expires at the gateway.
            while let Ok(true) = this.update(cx, |shell, cx| {
                let waiting = shell.devices.pool.job.is_some();
                if !waiting {
                    shell.return_pool_device(&renewing.session, cx);
                }
                waiting
            }) {
                cx.background_executor().timer(Duration::from_secs(5)).await;
            }
        });
        self.devices.pool.held.push(Held {
            lease,
            _renewal: renewal,
        });
    }

    fn return_pool_device(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(lease) = self.devices.pool.lease(session) else {
            return;
        };
        let session = session.to_owned();
        self.pool_job(
            "Returning the device…",
            move |_| lease.release(),
            move |shell, result, cx| match result {
                Ok(()) => {
                    shell.devices.pool.forget(&session);
                    if let Some(state) = &mut shell.devices.session
                        && state.pool_shot.as_ref().is_some_and(|s| s.0 == session)
                    {
                        state.clear_pool_shot(cx);
                    }
                    shell.devices.pool.message = Some(Ok("Returned to the pool."));
                }
                Err(why) => shell.devices.pool.message = Some(Err(why)),
            },
            cx,
        );
    }

    fn photograph_pool_device(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(lease) = self.devices.pool.lease(session) else {
            return;
        };
        let session = session.to_owned();
        self.pool_job(
            "Taking a screenshot…",
            move |cancel| {
                lease.screenshot(cancel).map(|frame| Screen {
                    png: frame.png,
                    size: frame.size,
                    image: pictures::drawn(frame.preview),
                })
            },
            move |shell, result, cx| match result {
                Ok(shot) => {
                    // The panel may have closed, or the lease ended, meanwhile.
                    if shell.devices.pool.lease(&session).is_some()
                        && let Some(state) = &mut shell.devices.session
                    {
                        state.clear_pool_shot(cx);
                        state.pool_shot = Some((session, shot));
                    }
                }
                Err(why) => shell.devices.pool.message = Some(Err(why)),
            },
            cx,
        );
    }

    /// Returns what Globe still holds as it quits, within a few seconds.
    /// Anything that fails expires at the gateway.
    pub(in crate::shell) fn return_pool_leases(&mut self) {
        let pool = &mut self.devices.pool;
        if let Some(job) = &pool.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let leases: Vec<_> = pool.held.drain(..).map(|held| held.lease).collect();
        std::thread::scope(|scope| {
            for lease in &leases {
                scope.spawn(move || {
                    let _ = lease.delete(QUIT_SECONDS);
                    lease.discard();
                });
            }
        });
    }

    pub(super) fn pool_view(&self, state: &Session, cx: &mut Context<Self>) -> Div {
        let pool = &self.devices.pool;
        let busy = pool.job.is_some();
        const WAIT: &str = "Wait for the pool to answer.";
        let note = |text: String| {
            div()
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(ui::MUTED)
                .child(text)
        };
        let column = || div().flex().flex_col().gap(px(10.)).min_w_0();
        let row = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
        };
        let mut card = column()
            .w_full()
            .bg(ui::RAISED)
            .rounded(px(12.))
            .p(px(16.))
            .child(
                row()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::STRONG)
                            .child("Simlock device pool"),
                    )
                    .child(
                        button("device-pool-find", "Find pool devices")
                            .small()
                            .when(busy, |b| b.off(WAIT))
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, _, cx| s.find_pool_devices(cx))),
                    ),
            )
            .child(note(
                "Lease a device from the Simlock gateway your shell’s agent-device variables name. Agents in Globe get neither the lease nor the token from this panel.".into(),
            ));
        if let Some(message) = &pool.message {
            let (text, color) = match message {
                Ok(text) => (*text, ui::GOOD),
                Err(why) => (*why, ui::DANGER),
            };
            card = card.child(note(text.into()).text_color(color));
        }
        if let Some(job) = &pool.job {
            card = card.child(
                row().child(note(job.doing.into())).child(
                    button("device-pool-cancel", "Cancel")
                        .quiet()
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, _, _| {
                            if let Some(job) = &s.devices.pool.job {
                                job.cancel.store(true, Ordering::Relaxed);
                            }
                        })),
                ),
            );
        }
        for (index, held) in pool.held.iter().enumerate() {
            let offer = &held.lease.offer;
            let session = held.lease.session.clone();
            card = card.child(
                row()
                    .child(
                        column()
                            .gap(px(2.))
                            .child(div().child(format!("{} · Leased", offer.model)))
                            .child(note(offer.detail())),
                    )
                    .child(
                        row()
                            .child(
                                button(("device-pool-shot", index), "Screenshot")
                                    .small()
                                    .name(format!("Take a screenshot of {}", offer.model))
                                    .when(busy, |b| b.off(WAIT))
                                    .acts_on(session.clone())
                                    .on_click(cx.listener(|s, id: &String, _, cx| {
                                        s.photograph_pool_device(id, cx)
                                    })),
                            )
                            .child(
                                button(("device-pool-return", index), "Return to pool")
                                    .small()
                                    .name(format!("Return {} to the pool", offer.model))
                                    .when(busy, |b| b.off(WAIT))
                                    .acts_on(session.clone())
                                    .on_click(cx.listener(|s, id: &String, _, cx| {
                                        s.return_pool_device(id, cx)
                                    })),
                            ),
                    ),
            );
            if let Some((owner, shot)) = &state.pool_shot
                && *owner == session
            {
                card = card.child(shot.display(false, cx)).child(
                    row()
                        .justify_start()
                        .child(
                            button("device-pool-attach", "Add to draft")
                                .small()
                                .when(state.thread.is_none(), |b| {
                                    b.off("Open Devices from a local chat.")
                                })
                                .acts_on((session.clone(), state.thread))
                                .on_click(cx.listener(|s, _, window, cx| {
                                    let Some(png) = s
                                        .devices
                                        .session
                                        .as_ref()
                                        .and_then(|state| state.pool_shot.as_ref())
                                        .map(|(_, shot)| shot.png.clone())
                                    else {
                                        return;
                                    };
                                    if let Err(why) = s.attach_screenshot(png, window, cx) {
                                        s.devices.pool.message = Some(Err(why));
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            button("device-pool-clear", "Clear screen")
                                .quiet()
                                .small()
                                .acts_on(session.clone())
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(state) = &mut s.devices.session {
                                        state.clear_pool_shot(cx);
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
        }
        let Some(client) = &pool.client else {
            return card;
        };
        let address = client.gateway.address().to_owned();
        card = card.child(note(format!("Offered by {address}")));
        if pool.offers.is_empty() {
            card = card.child(note("The pool has no phone or tablet to lease now.".into()));
        }
        let full = pool.held.len() >= MOST_LEASES;
        for (index, offer) in pool.offers.iter().enumerate() {
            let mut about = column()
                .gap(px(2.))
                .child(div().child(offer.model.clone()))
                .child(note(offer.detail()));
            if offer.physical {
                about = about.child(note(
                    "Accounts, files and settings on it stay for its next user.".into(),
                ));
            }
            card = card.child(
                row().child(about).child(
                    button(("device-pool-lease", index), "Lease")
                        .small()
                        .name(format!("Lease {}, {}", offer.model, offer.detail()))
                        .when(full, |b| {
                            b.off("Return a device first. Globe holds two at once.")
                        })
                        .when(busy, |b| b.off(WAIT))
                        .acts_on((address.clone(), offer.id()))
                        .on_click(cx.listener(|s, shown: &(String, String), _, cx| {
                            s.lease_pool_device(shown, cx)
                        })),
                ),
            );
        }
        card.child(note(
            "A lease is renewed while Globe runs, and returned after an hour or when Globe quits."
                .into(),
        ))
    }
}

#[cfg(test)]
#[path = "pool_tests.rs"]
mod tests;
