//! Phone access on screen: the switch, what stands in the way, pairing and the
//! paired phones. It shows what [`globe_host::phone`] reports and asks it for
//! changes. That runs in the host, or in this process when there is none.

use crate::{
    press::{Fixed, Press},
    ui::{self, button},
};
use globe_engine::engine::Engine;
use globe_host::phone::{Ask, CodexSignIn, Link, PORT, Pairing, Phone, Problem, Setup, Status};
use gpui::{prelude::*, *};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

/// The empty modules a reader needs around a code.
const QUIET: usize = 4;
/// A stand-in for `tailscale`. With one set, the listener takes any free port.
#[cfg(test)]
pub(super) struct Fake(pub PathBuf);
#[cfg(test)]
impl Global for Fake {}

/// The phone access that the last shell of a test started.
#[cfg(test)]
pub(super) struct Running(pub Arc<Phone>);
#[cfg(test)]
impl Global for Running {}

/// A QR code as its dark modules, with room for the quiet edge.
struct Squares {
    /// Modules along one side, the edge included.
    side: usize,
    dark: Vec<(usize, usize)>,
}

fn squares(text: &str) -> Option<Squares> {
    let code = qrcode::QrCode::new(text).ok()?;
    let width = code.width();
    let dark = code.into_colors().into_iter().enumerate();
    Some(Squares {
        side: width + 2 * QUIET,
        dark: dark
            .filter(|(_, color)| *color == qrcode::Color::Dark)
            .map(|(i, _)| (i % width + QUIET, i / width + QUIET))
            .collect(),
    })
}

/// Where phone access runs.
enum Control {
    /// Globe has nowhere to save, so there is none.
    Nowhere,
    Here(Arc<Phone>),
    /// In the host, across the link.
    Host(Engine),
}

pub(super) struct PhoneAccess {
    control: Control,
    /// What it last reported.
    status: Status,
    /// It has reported since the window last had to reach it.
    known: bool,
    /// The squares of the code on screen.
    squares: Option<(String, Arc<Squares>)>,
    /// The device whose removal waits for a second click.
    removing: Option<String>,
    /// Counts the code's time down.
    tick: Option<Task<()>>,
    /// Hears what phone access in this process reports.
    _reports: Option<Task<()>>,
}

/// What is wrong, and the one thing to do about it.
fn explain(problem: Problem) -> (String, String) {
    let (wrong, next): (&str, String) = match problem {
        Problem::NotInstalled => (
            "Tailscale isn’t installed.",
            "Install it from tailscale.com/download on this computer and on your phone".into(),
        ),
        Problem::NotSignedIn => ("Tailscale isn’t signed in.", "Sign in to Tailscale".into()),
        Problem::NotRunning => (
            "Tailscale isn’t running.",
            "Open Tailscale and connect".into(),
        ),
        Problem::HttpsOff => (
            "HTTPS is off in your Tailscale network.",
            "Turn on HTTPS certificates at login.tailscale.com/admin/dns".into(),
        ),
        Problem::PermissionDenied => (
            "Tailscale didn’t let Globe change its settings.",
            "Run `sudo tailscale set --operator=$USER` once".into(),
        ),
        Problem::PortInUse => (
            "Your Tailscale port 8790 already serves something else. Globe left it alone.",
            format!("If you don’t need that, run `tailscale serve --https={PORT} off`"),
        ),
        Problem::Funnel => (
            "Funnel is on for port 8790. It would put Globe on the public internet, so Globe \
             won’t use the port.",
            format!("Run `tailscale funnel --https={PORT} off`"),
        ),
        Problem::Failed => (
            "Tailscale didn’t do what Globe asked.",
            "Check `tailscale serve status`".into(),
        ),
    };
    (wrong.into(), format!("{next}, then press Try again."))
}

fn ago(then: SystemTime) -> String {
    let minutes = then.elapsed().unwrap_or_default().as_secs() / 60;
    match minutes {
        0 => "just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..2880 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

fn line(text: impl Into<SharedString>) -> Div {
    div()
        .line_height(px(20.))
        .text_color(ui::MUTED)
        .child(text.into())
}

fn warning(text: impl Into<SharedString>) -> Div {
    line(text).text_color(ui::DANGER)
}

/// Black on white in every theme, so that a phone can read it.
fn code_view(squares: Arc<Squares>) -> Div {
    // Whole pixels, so that no seam shows between modules.
    let module = (240. / squares.side as f32).floor().max(3.);
    let side = px(module * squares.side as f32);
    div()
        .debug_selector(|| "pair-qr".into())
        .flex_shrink_0()
        .size(side)
        .bg(rgb(0xffffff))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    for &(x, y) in &squares.dark {
                        let at = point(px(module * x as f32), px(module * y as f32));
                        let cell = Bounds::new(bounds.origin + at, size(px(module), px(module)));
                        window.paint_quad(fill(cell, rgb(0x000000)));
                    }
                },
            )
            .size_full(),
        )
}

impl PhoneAccess {
    /// `folder` is where the settings are. With `apart`, phone access runs in
    /// the host that `engine` links to.
    pub fn new(
        engine: Engine,
        folder: Option<PathBuf>,
        apart: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            control: Control::Nowhere,
            status: Status::default(),
            known: !apart,
            squares: None,
            removing: None,
            tick: None,
            _reports: None,
        };
        if apart {
            this.control = Control::Host(engine);
            return this;
        }
        let Some(folder) = folder else {
            return this;
        };
        let setup = Setup::new(folder);
        // A test never reaches the real program.
        #[cfg(test)]
        let setup = {
            let fake = cx.try_global::<Fake>().map(|fake| fake.0.clone());
            Setup {
                program: Some(fake.unwrap_or_else(|| "/no-tailscale".into())),
                port: 0,
                again: Duration::from_millis(100),
                ..setup
            }
        };
        let (tell, heard) = async_channel::unbounded();
        let phone = Arc::new(Phone::start(engine, setup, move |status| {
            let _ = tell.try_send(status.clone());
        }));
        #[cfg(test)]
        cx.set_global(Running(phone.clone()));
        this.status.on = phone.on();
        this.control = Control::Here(phone);
        this._reports = Some(cx.spawn(async move |this, cx| {
            while let Ok(status) = heard.recv().await {
                if this.update(cx, |this, cx| this.report(status, cx)).is_err() {
                    break;
                }
            }
        }));
        this
    }

    /// Shows how things are now.
    pub fn report(&mut self, status: Status, cx: &mut Context<Self>) {
        // The account decides which models Codex lists, here and on the phone. A
        // window that opened since asks for them anyway.
        if self.known && status.codex.is_some() && status.codex != self.status.codex {
            crate::models::refresh(cx);
        }
        match (&status.pairing, &status.link) {
            (Pairing::Code { code, .. }, Link::Ready(address)) => {
                if self.squares.as_ref().is_none_or(|(shown, _)| shown != code) {
                    // The code goes after `#`, which a browser sends to no server.
                    let link = format!("https://{address}/pair#code={code}");
                    self.squares = squares(&link).map(|s| (code.clone(), Arc::new(s)));
                }
                self.tick.get_or_insert_with(|| {
                    cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor().timer(Duration::from_secs(1)).await;
                            if this.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                });
            }
            _ => {
                self.squares = None;
                self.tick = None;
            }
        }
        self.status = status;
        self.known = true;
        cx.notify();
    }

    /// The host can't be asked now, so nothing it said counts any more.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        if matches!(self.control, Control::Host(_)) {
            self.report(Status::default(), cx);
            self.known = false;
            self.removing = None;
        }
    }

    fn ask(&self, ask: Ask) {
        match &self.control {
            Control::Nowhere => {}
            Control::Here(phone) => phone.ask(ask),
            Control::Host(engine) => {
                if let Ok(ask) = serde_json::to_value(globe_host::Ask::Phone(ask)) {
                    engine.ask_host(ask);
                }
            }
        }
    }

    /// Has the host say how things are, as after linking to it.
    pub fn report_again(&self) {
        self.ask(Ask::Report);
    }

    pub fn is_on(&self) -> bool {
        self.status.on
    }

    fn switch(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.status.on || !self.known || matches!(self.control, Control::Nowhere) {
            return;
        }
        self.ask(Ask::Switch(on));
        self.status.on = on;
        if !on {
            self.removing = None;
        }
        cx.notify();
    }

    /// Call it before the engine shuts down. Phone access in the host goes on.
    pub fn shutdown(&mut self) {
        if let Control::Here(phone) = &self.control {
            phone.shutdown();
        }
    }

    /// Looks again, when the page is shown or the user asks.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        self.ask(Ask::Check);
        cx.notify();
    }

    fn pair(&mut self, cx: &mut Context<Self>) {
        self.ask(Ask::Pair);
        cx.notify();
    }

    /// The pairing part or the page closed, so no code stays behind.
    pub fn cancel_pairing(&mut self, cx: &mut Context<Self>) {
        self.ask(Ask::CancelPairing);
        self.status.pairing = Pairing::None;
        self.squares = None;
        self.tick = None;
        self.removing = None;
        cx.notify();
    }

    fn remove(&mut self, device: String, cx: &mut Context<Self>) {
        self.removing = None;
        self.ask(Ask::Remove(device));
        cx.notify();
    }

    fn switch_view(&self, cx: &mut Context<Self>) -> Div {
        let on = self.status.on;
        let state = match &self.status.link {
            _ if !self.known => line(
                "Globe can’t reach the process that lets phones in, so it can’t say or change this \
                 now. Phones can still be connected.",
            ),
            Link::Off => line("Off. Globe accepts no phones."),
            Link::Busy(doing) => line(doing.clone()),
            Link::Ready(address) => line(format!("On. Phones connect to {address}.")),
            Link::Problem(problem) => warning(explain(*problem).0),
            Link::Broken(why) => warning(why.clone()),
        };
        let toggle = ui::switch("phone-switch", "Phone access", on)
            .acts_on(if on { "turn off" } else { "turn on" })
            .on_click(cx.listener(move |this, _, _, cx| this.switch(!on, cx)));
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(14.))
            .py(px(14.))
            .border_t_1()
            .border_b_1()
            .border_color(ui::BORDER)
            .child(
                div()
                    .debug_selector(|| "phone-state".into())
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Let paired phones connect"),
                    )
                    .child(state),
            )
            .when(self.known, |row| row.child(toggle))
    }

    /// The one next step when something is in the way.
    fn problem_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        let next = match &self.status.link {
            Link::Problem(problem) => Some(explain(*problem).1),
            Link::Broken(_) => None,
            _ => return None,
        };
        let retry = button("phone-retry", "Try again")
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| this.check(cx)));
        Some(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(10.))
                .children(next.map(|next| line(next).text_color(ui::STRONG)))
                .child(retry),
        )
    }

    fn pairing_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !matches!(self.status.link, Link::Ready(_)) {
            return None;
        }
        let pair = button("pair-phone", "Pair a phone")
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| this.pair(cx)));
        let column = div().flex().flex_col().items_start().gap(px(10.));
        Some(match &self.status.pairing {
            Pairing::None => column.child(pair),
            Pairing::Ended => column.child(line("That code no longer works.")).child(pair),
            Pairing::Paired(name) => column.child(line(format!("{name} is paired."))).child(pair),
            Pairing::Code { code, ends } => {
                let (Link::Ready(address), Some((_, squares))) = (&self.status.link, &self.squares)
                else {
                    return None;
                };
                let left = ends.duration_since(SystemTime::now()).unwrap_or_default();
                let left = left.as_millis().div_ceil(1000);
                // In fours, which the phone app joins again.
                let grouped: Vec<&str> = (0..code.len())
                    .step_by(4)
                    .map(|i| &code[i..code.len().min(i + 4)])
                    .collect();
                let typed = |label: &'static str, value: String| {
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(12.)).child(label))
                        .child(
                            div()
                                .font_family(ui::code(cx))
                                .text_color(ui::STRONG)
                                .child(value),
                        )
                };
                let done = button("pair-done", "Done")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_pairing(cx)));
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(18.))
                    .child(code_view(squares.clone()))
                    .child(
                        column
                            .flex_1()
                            .min_w(px(220.))
                            .text_color(ui::MUTED)
                            .child(line("Scan this with the Globe app on your phone."))
                            .child(line("Or type these into the app:"))
                            .child(typed("Address", address.to_string()))
                            .child(typed("Code", grouped.join(" ")))
                            .child(line(format!(
                                "Works once, for {}:{:02} more.",
                                left / 60,
                                left % 60
                            )))
                            .child(done),
                    )
            }
        })
    }

    fn devices_view(&self, cx: &mut Context<Self>) -> Div {
        let list = div().w_full().flex().flex_col();
        if !self.known {
            return list;
        }
        if !self.status.on {
            return list.child(line(
                "No phone can connect while this is off. Turn it on to see or remove the phones \
                 you paired.",
            ));
        }
        // It is still starting, or could not.
        if self.status.port.is_none() {
            return list;
        }
        let list = list.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Paired phones"),
        );
        if self.status.devices.is_empty() {
            return list.child(line("None yet."));
        }
        list.children(
            self.status
                .devices
                .iter()
                .enumerate()
                .map(|(index, device)| {
                    let id = device.id.clone();
                    let row = div()
                        .debug_selector(move || format!("phone-device-{index}"))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .py(px(12.))
                        .border_b_1()
                        .border_color(ui::BORDER);
                    let about = div().flex_1().min_w_0().flex().flex_col().gap(px(3.));
                    if self.removing.as_ref() == Some(&device.id) {
                        let question = format!(
                            "Remove {}? It is cut off at once, and has to pair again.",
                            device.name
                        );
                        let remove = button(("confirm-remove", index), "Remove")
                            .danger()
                            .acts_on(id.clone())
                            .on_click(
                                cx.listener(|this, id: &String, _, cx| this.remove(id.clone(), cx)),
                            );
                        let keep = button(("keep-phone", index), "Cancel")
                            .acts_on(id)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.removing = None;
                                cx.notify();
                            }));
                        row.child(about.child(line(question).text_color(ui::STRONG)))
                            .child(remove)
                            .child(keep)
                    } else {
                        let remove = button(("remove-phone", index), "Remove")
                            .name(format!("Remove {}", device.name))
                            .acts_on(id)
                            .on_click(cx.listener(|this, id: &String, _, cx| {
                                this.removing = Some(id.clone());
                                cx.notify();
                            }));
                        let used = format!("Last used {}", ago(device.last_used));
                        row.child(
                            about
                                .child(div().truncate().child(device.name.clone()))
                                .child(line(used).text_size(px(12.))),
                        )
                        .child(remove)
                    }
                }),
        )
    }
}

impl Render for PhoneAccess {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "phone-access".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(line(
                "A paired phone can read your threads, send prompts and approve commands on this \
                 computer. It can also start threads that run commands without asking. While Codex \
                 is signed out, it can sign Codex in to ChatGPT. Pair only phones that you control.",
            )
            .text_color(ui::STRONG))
            .child(line(
                "Phones reach this computer over your private Tailscale network. They stay \
                 connected when you close Globe’s window, and this computer has to be awake. To \
                 end phone access, turn this off.",
            ))
            .child(self.switch_view(cx))
            .children(self.problem_view(cx))
            .children(self.status.problem.clone().map(warning))
            .children(self.status.notice.clone().map(warning))
            .children(self.status.codex.as_ref().map(|CodexSignIn { phone, at }| {
                line(format!("{phone} signed Codex in to ChatGPT {}.", ago(*at)))
                    .debug_selector(|| "phone-codex".into())
                    .text_color(ui::STRONG)
            }))
            .children(self.pairing_view(cx))
            .child(self.devices_view(cx))
    }
}

#[cfg(test)]
mod tests;
