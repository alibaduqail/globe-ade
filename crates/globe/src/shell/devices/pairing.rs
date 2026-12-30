//! A tool can request the pairing sheet. Only a local click can choose the
//! destination and redeem the originating thread’s one-use secret.
use super::*;
use crate::ui::{self, button};
use gpui_component::input::Input;
use serde_json::json;
use service::Endpoint;

const DECLINED: &str = "Device pairing was declined or could not be completed.";
const WINDOW: Duration = Duration::from_secs(270);

pub(super) struct Pairing {
    id: String,
    thread: String,
    secret_ref: String,
    address: Entity<InputState>,
    expires: Instant,
    _timeout: Task<()>,
    work: Option<Job>,
    error: Option<&'static str>,
}

impl Shell {
    pub(in crate::shell) fn offer_pairing(
        &mut self,
        id: String,
        thread: String,
        secret_ref: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.device_origin(&thread, cx).is_none()
            || self.devices.pairing.is_some()
            || self
                .devices
                .session
                .as_ref()
                .is_some_and(|s| s.job.is_some() || s.movie.is_some() || s.request.is_some())
        {
            self.engine.answer_desktop_tool(id, Err(DECLINED.into()));
            return;
        }
        self.open_panel(Panel::Devices, window, cx);
        if self.devices.session.is_none() {
            self.engine.answer_desktop_tool(id, Err(DECLINED.into()));
            return;
        }
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.23:41235"));
        let expires = Instant::now() + WINDOW;
        let handle = id.clone();
        let timeout = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WINDOW).await;
            let _ = this.update(cx, |shell, cx| shell.cancel_pairing_request(&handle, cx));
        });
        self.devices.pairing = Some(Pairing {
            id,
            thread,
            secret_ref,
            address,
            expires,
            _timeout: timeout,
            work: None,
            error: None,
        });
        cx.notify();
    }

    pub(in crate::shell) fn cancel_pairing_request(&mut self, id: &str, cx: &mut Context<Self>) {
        if self
            .devices
            .pairing
            .as_ref()
            .is_some_and(|request| request.id == id)
        {
            self.resolve_pairing(Err("The pairing request expired or was cancelled."));
            cx.notify();
        }
    }

    pub(super) fn resolve_pairing(&mut self, result: Result<(), &'static str>) {
        let Some(request) = self.devices.pairing.take() else {
            return;
        };
        let reply = result
            .map(|_| json!({"paired":true}))
            .map_err(|_| DECLINED.to_string());
        self.engine.answer_desktop_tool(request.id, reply);
        if let Some(session) = &mut self.devices.session {
            session.message = Some(
                result.map(|_| "Device paired. Find devices to choose the new connection.".into()),
            );
        }
    }

    fn pair_wireless(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(request) = &self.devices.pairing else {
            return;
        };
        if request.id != id || request.work.is_some() {
            return;
        }
        if self.panel != Some(Panel::Devices)
            || self.device_origin(&request.thread, cx).is_none()
            || Instant::now() >= request.expires
        {
            self.cancel_pairing_request(id, cx);
            return;
        }
        let endpoint = match Endpoint::parse(&request.address.read(cx).value()) {
            Ok(value) => value,
            Err(why) => {
                if let Some(pending) = &mut self.devices.pairing {
                    pending.error = Some(why);
                }
                cx.notify();
                return;
            }
        };
        let thread = request.thread.clone();
        let secret_ref = request.secret_ref.clone();
        let Ok(code) = self.consume_pairing_secret(&thread, &secret_ref, cx) else {
            self.resolve_pairing(Err(
                "The approved code is no longer available. Request a new one to try again.",
            ));
            cx.notify();
            return;
        };
        let Some(current) = self.devices.pairing.as_mut().filter(|r| r.id == id) else {
            return;
        };
        current.error = None;
        let handle = current.id.clone();
        let roots = self
            .spaces
            .iter()
            .map(|space| space.project.root.clone())
            .collect::<Vec<_>>();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    Service::locate(&roots).pair(&endpoint, code.as_bytes(), &stop)
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell
                    .devices
                    .pairing
                    .as_ref()
                    .is_some_and(|r| r.id == handle)
                {
                    shell.resolve_pairing(result);
                    cx.notify();
                }
            });
        });
        current.work = Some(Job {
            phase: Phase::Command,
            cancel,
            _task: task,
        });
        cx.notify();
    }
}

impl Pairing {
    pub(super) fn view(&self, cx: &mut Context<Shell>) -> Div {
        let waiting = self.work.is_some();
        let caption = |line: &'static str| {
            div()
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(ui::MUTED)
                .child(line)
        };
        div().flex().flex_col().w_full().gap(px(12.)).bg(ui::RAISED).rounded(px(12.)).p(px(18.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Pair an Android device for wireless debugging"))
            .child(caption("Your current chat requested pairing. Pairing trusts this computer to debug the device. Only pair a device you own or are authorized to test."))
            .child(caption("On Android, open Developer options → Wireless debugging → Pair device with pairing code. Use the IP address and pairing port shown there."))
            .child(Input::new(&self.address).aria_label("Private IP address and pairing port").disabled(waiting).w_full())
            .child(caption("Pair uses your approved one-time code. The agent receives only the result. To revoke trust, forget this computer in Android’s Wireless debugging settings."))
            .when_some(self.error,|card,why|card.child(caption(why).text_color(ui::DANGER)))
            .child(div().flex().items_center().gap(px(8.))
                .child(button("device-pair",if waiting{"Pairing…"}else{"Pair"}).main()
                    .when(waiting,|button|button.off("Pairing is already in progress."))
                    .acts_on(self.id.clone()).on_click(cx.listener(|shell,id:&String,_,cx|shell.pair_wireless(id,cx))))
                .child(button("device-decline",if waiting{"Cancel"}else{"Decline"}).quiet()
                    .acts_on(self.id.clone()).on_click(cx.listener(|shell,id:&String,_,cx|shell.cancel_pairing_request(id,cx)))))
    }
}

#[cfg(test)]
mod tests {
    use crate::shell::tests::{click, setup};
    use gpui::{TestAppContext, px, size};
    use std::time::Duration;

    #[gpui::test]
    fn the_local_pairing_sheet_rejects_invalid_addresses_before_redeeming_and_expires(
        cx: &mut TestAppContext,
    ) {
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1160.), px(960.)));
        let thread = w.read(|cx| {
            let s = shell.read(cx);
            let space = &s.spaces[s.active];
            space.threads[space.selected].read(cx).id().to_owned()
        });
        let offer = |w: &mut gpui::VisualTestContext, name: &str| {
            w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    s.offer_pairing(
                        name.to_owned(),
                        thread.clone(),
                        "unused-reference".into(),
                        window,
                        cx,
                    )
                })
            });
            w.run_until_parked();
            assert!(w.debug_bounds("device-pair").is_some());
            assert!(w.debug_bounds("device-scan").is_none());
        };
        offer(w, "first");
        click(w, "device-pair");
        w.run_until_parked();
        w.read(|cx| {
            let request = shell
                .read(cx)
                .devices
                .pairing
                .as_ref()
                .expect("correct the address");
            assert!(request.error.is_some());
            assert!(request.work.is_none());
        });
        click(w, "device-decline");
        w.run_until_parked();
        assert!(w.debug_bounds("device-pair").is_none());
        w.update(|window, cx| shell.update(cx, |s, cx| s.close_settings(window, cx)));
        offer(w, "next");
        w.update(|_, cx| shell.update(cx, |s, cx| s.cancel_pairing_request("first", cx)));
        w.run_until_parked();
        assert!(w.debug_bounds("device-pair").is_some());
        w.executor().advance_clock(Duration::from_secs(271));
        w.run_until_parked();
        assert!(w.debug_bounds("device-pair").is_none());
        w.update(|window, cx| shell.update(cx, |s, cx| s.close_settings(window, cx)));
        offer(w, "last");
        w.update(|window, cx| shell.update(cx, |s, cx| s.close_settings(window, cx)));
        w.read(|cx| assert!(shell.read(cx).devices.pairing.is_none()));
    }
}
