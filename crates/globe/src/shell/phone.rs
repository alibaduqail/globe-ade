//! Phone access: the switch, what it takes to reach this computer, pairing and
//! the paired phones. The listener decides who gets in. Tailscale and the disk
//! run off the window's thread.

use crate::{
    press::{Fixed, Press},
    saved_file,
    ui::{self, button},
};
use globe_engine::engine::Engine;
use globe_remote::{CodexSignIn, Device, Listener, Options, Problem, Tailscale};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, SystemTime},
};

/// The port on the Tailscale network, and the one the listener prefers here.
/// Funnel can't open it to the internet.
const PORT: u16 = 8790;
/// The empty modules a reader needs around a code.
const QUIET: usize = 4;
/// How soon to look again after a trouble that can pass by itself, as when
/// Tailscale comes up later than Globe after a restart of the computer.
const AGAIN: Duration = Duration::from_secs(30);
/// The longest that quitting waits for Tailscale.
const QUIT: Duration = Duration::from_secs(3);

/// A stand-in for `tailscale`. With one set, the listener takes any free port.
#[cfg(test)]
pub(super) struct Fake(pub PathBuf);
#[cfg(test)]
impl Global for Fake {}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    on: bool,
    /// The ports of ours that a Tailscale handler may still send to.
    ports: Vec<u16>,
}

/// What is kept between runs, in the folder of the app's settings.
pub(crate) struct Store {
    folder: PathBuf,
    on: AtomicBool,
    ports: Mutex<Vec<u16>>,
}

impl Store {
    const FILE: &str = "phone-access.json";

    /// Off unless the file says that it is on.
    pub fn read(folder: PathBuf) -> Self {
        let saved: Saved = fs::read(folder.join(Self::FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            folder,
            on: saved.on.into(),
            ports: Mutex::new(saved.ports),
        }
    }

    fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    fn ports(&self) -> MutexGuard<'_, Vec<u16>> {
        self.ports.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes what is wanted now, whatever order the writes run in.
    fn write(&self) -> io::Result<()> {
        let ports = self.ports();
        let saved = Saved {
            on: self.on(),
            ports: ports.clone(),
        };
        saved_file::prepare(&self.folder, |out| {
            out.write_all(&serde_json::to_vec(&saved)?)
        })?
        .persist(self.folder.join(Self::FILE))?;
        Ok(())
    }
}

/// Where a phone would find this computer.
enum Link {
    Off,
    Busy(&'static str),
    /// The name and port that Tailscale serves.
    Ready(SharedString),
    Problem(Problem),
    /// The listener did not start.
    Broken(SharedString),
}

enum Pairing {
    None,
    Code {
        code: String,
        ends: SystemTime,
        squares: Arc<Squares>,
        /// Counts the time down.
        _tick: Task<()>,
    },
    /// No phone can use the code any more.
    Ended,
    Paired(SharedString),
}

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

pub(super) struct PhoneAccess {
    engine: Engine,
    /// Absent when Globe has nowhere to save.
    store: Option<Arc<Store>>,
    /// Instead of the `tailscale` that is found.
    program: Option<PathBuf>,
    port: u16,
    listener: Option<Arc<Listener>>,
    link: Link,
    /// Something that went wrong and does not change the state above.
    notice: Option<SharedString>,
    /// A phone signed Codex in. It stays until Globe quits, for whoever comes back.
    codex: Option<CodexSignIn>,
    pairing: Pairing,
    devices: Vec<Device>,
    /// The device whose removal waits for a second click.
    removing: Option<String>,
    /// The last of the jobs that have to run one after another.
    work: Option<Task<()>>,
    watching: Option<Task<()>>,
    /// Waits to look for Tailscale again.
    again: Option<Task<()>>,
    /// The last check of a link that worked failed, so the next one decides.
    doubted: bool,
    /// Counts the switch, so that what an earlier setting started is dropped.
    round: usize,
    switched: bool,
}

/// What the phone calls this computer.
fn computer_name() -> String {
    let system = rustix::system::uname();
    let name = system.nodename().to_string_lossy();
    match name.strip_suffix(".local").unwrap_or(&name) {
        "" => "Computer".into(),
        name => name.into(),
    }
}

fn tailscale(program: Option<PathBuf>) -> Result<Tailscale, Problem> {
    program.map_or_else(Tailscale::find, |program| Ok(Tailscale::at(program)))
}

/// Takes down the handler that may send to one of our ports, if one may.
fn remove_handler(store: &Store, program: Option<PathBuf>) -> Result<(), Problem> {
    let ports = store.ports().clone();
    if ports.is_empty() {
        return Ok(());
    }
    match tailscale(program).and_then(|tailscale| tailscale.unpublish(PORT, &ports)) {
        // Without Tailscale there is no handler.
        Ok(()) | Err(Problem::NotInstalled) => {
            store.ports().clear();
            let _ = store.write();
            Ok(())
        }
        Err(problem) => Err(problem),
    }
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
    pub fn new(engine: Engine, store: Option<Arc<Store>>, cx: &mut Context<Self>) -> Self {
        #[cfg(test)]
        let (program, port) = {
            // A test never reaches the real program.
            let fake = cx.try_global::<Fake>().map(|fake| fake.0.clone());
            (Some(fake.unwrap_or_else(|| "/no-tailscale".into())), 0)
        };
        #[cfg(not(test))]
        let (program, port) = (None, PORT);
        let mut this = Self {
            engine,
            store,
            program,
            port,
            listener: None,
            link: Link::Off,
            notice: None,
            codex: None,
            pairing: Pairing::None,
            devices: Vec::new(),
            removing: None,
            work: None,
            watching: None,
            again: None,
            doubted: false,
            round: 0,
            switched: false,
        };
        match &this.store {
            Some(store) if store.on() => this.start(cx),
            // A handler that could not be removed before.
            Some(store) if !store.ports().is_empty() => this.unpublish(cx),
            _ => {}
        }
        this
    }

    fn on(&self) -> bool {
        self.store.as_ref().is_some_and(|store| store.on())
    }

    fn switch(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        if on == store.on() {
            return;
        }
        store.on.store(on, Ordering::Relaxed);
        self.switched = true;
        self.notice = None;
        cx.spawn(async move |this, cx| {
            let saved = cx.background_spawn(async move { store.write() }).await;
            if saved.is_err() {
                let _ = this.update(cx, |this, cx| {
                    this.notice =
                        Some("Globe couldn’t save this setting, so a restart may undo it.".into());
                    cx.notify();
                });
            }
        })
        .detach();
        if on {
            self.start(cx);
        } else {
            self.close();
            self.link = Link::Off;
            self.unpublish(cx);
        }
        cx.notify();
    }

    /// Cuts off every phone before it returns.
    fn close(&mut self) {
        self.round += 1;
        self.watching = None;
        self.again = None;
        self.pairing = Pairing::None;
        self.devices.clear();
        self.removing = None;
        if let Some(listener) = self.listener.take() {
            listener.close();
        }
    }

    /// Call it before the engine shuts down.
    pub fn shutdown(&mut self) {
        self.close();
        let Some(store) = self.store.clone() else {
            return;
        };
        // The write that the switch started may not have run yet.
        if self.switched {
            let _ = store.write();
        }
        if store.ports().is_empty() {
            return;
        }
        // While Globe is closed, any program may take its port, and a handler
        // left behind would show that program to the Tailscale network.
        let program = self.program.clone();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let _ = remove_handler(&store, program);
            let _ = done.send(());
        });
        let _ = finished.recv_timeout(QUIT);
    }

    /// Runs `job` in the background after the jobs before it, then `done`.
    fn queue<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        job: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let before = self.work.take();
        self.work = Some(cx.spawn(async move |this, cx| {
            if let Some(before) = before {
                before.await;
            }
            let result = cx.background_spawn(async move { job() }).await;
            let _ = this.update(cx, |this, cx| done(this, result, cx));
        }));
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.round += 1;
        let round = self.round;
        self.link = Link::Busy("Starting…");
        let (engine, folder, port) = (self.engine.clone(), store.folder.join("phone"), self.port);
        let job = move || {
            let listen = |port| {
                let options = Options {
                    folder: folder.clone(),
                    name: computer_name(),
                    port,
                };
                Listener::start(engine.clone(), options)
            };
            // Another program may hold the usual port. Any other one does.
            listen(port).or_else(|_| listen(0))
        };
        self.queue(cx, job, move |this, started, cx| {
            // A listener that is no longer wanted closes as it is dropped here.
            if this.round != round {
                return;
            }
            match started {
                Ok(listener) => {
                    this.listener = Some(Arc::new(listener));
                    this.watch(cx);
                    this.refresh(cx);
                    this.link = Link::Busy("Checking Tailscale…");
                    this.publish(cx);
                }
                Err(error) => {
                    let why = format!("Globe couldn’t start phone access: {error}");
                    this.link = Link::Broken(why.into());
                }
            }
            cx.notify();
        });
    }

    /// Has Tailscale bring phones to the listener, or says why it can't.
    fn publish(&mut self, cx: &mut Context<Self>) {
        let (Some(store), Some(listener)) = (self.store.clone(), &self.listener) else {
            return;
        };
        let (program, local, round) = (self.program.clone(), listener.port(), self.round);
        let job = move || {
            let before = store.ports().clone();
            // On disk before the handler exists, so that a crash leaves a trace.
            let note = || {
                if !before.contains(&local) {
                    store.ports().push(local);
                }
                let _ = store.write();
            };
            let published = tailscale(program)
                .and_then(|tailscale| tailscale.publish(PORT, local, &before, note));
            if published.is_ok() {
                *store.ports() = vec![local];
                let _ = store.write();
            }
            published
        };
        self.queue(cx, job, move |this, published, cx| {
            let Some(listener) = this.listener.as_ref().filter(|_| this.round == round) else {
                return;
            };
            let passing = matches!(
                published,
                Err(Problem::NotRunning | Problem::NotSignedIn | Problem::Failed)
            );
            this.again = passing.then(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(AGAIN).await;
                    let _ = this.update(cx, |this, cx| this.publish(cx));
                })
            });
            // One slow answer from Tailscale must not shut out a phone that got in
            // until now. Nobody may be at the computer to try again.
            this.doubted = matches!(published, Err(Problem::Failed))
                && matches!(this.link, Link::Ready(_))
                && !this.doubted;
            if this.doubted {
                return;
            }
            match published {
                Ok(name) => {
                    listener.set_public_name(Some(&name));
                    this.link = Link::Ready(format!("{name}:{PORT}").into());
                }
                Err(problem) => {
                    listener.set_public_name(None);
                    listener.cancel_code();
                    this.pairing = Pairing::None;
                    this.link = Link::Problem(problem);
                }
            }
            cx.notify();
        });
    }

    fn unpublish(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let (program, round) = (self.program.clone(), self.round);
        let job = move || remove_handler(&store, program);
        self.queue(cx, job, move |this, removed, cx| {
            if this.round == round && removed.is_err() {
                let why = format!(
                    "Globe couldn’t remove its Tailscale handler. It tries again at its next \
                     start. To remove it now, run `tailscale serve --https={PORT} \
                     --set-path=/ off`."
                );
                this.notice = Some(why.into());
                cx.notify();
            }
        });
    }

    /// Looks again, when the page is shown or the user asks.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        match self.link {
            Link::Ready(_) => self.publish(cx),
            Link::Problem(_) => {
                self.link = Link::Busy("Checking Tailscale…");
                self.publish(cx);
            }
            Link::Broken(_) if self.on() => self.start(cx),
            _ => {}
        }
        self.refresh(cx);
        cx.notify();
    }

    fn watch(&mut self, cx: &mut Context<Self>) {
        let Some(listener) = &self.listener else {
            return;
        };
        let changes = listener.changes();
        self.watching = Some(cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Reads the devices and whether the code on screen still works.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(listener) = &self.listener else {
            return;
        };
        let devices = listener.devices();
        if matches!(self.pairing, Pairing::Code { .. }) && listener.code().is_none() {
            let known = |id: &str| self.devices.iter().any(|old| old.id == id);
            self.pairing = match devices.iter().find(|device| !known(&device.id)) {
                Some(device) => Pairing::Paired(device.name.clone().into()),
                None => Pairing::Ended,
            };
        }
        self.devices = devices;
        let codex = listener.codex_sign_in();
        if codex.is_some() && codex != self.codex {
            self.codex = codex;
            // The account decides which models Codex lists, here and on the phone.
            crate::models::refresh(cx);
        }
        cx.notify();
    }

    fn pair(&mut self, cx: &mut Context<Self>) {
        let (Some(listener), Link::Ready(address)) = (&self.listener, &self.link) else {
            return;
        };
        let offer = listener.new_code();
        // The code goes after `#`, which a browser sends to no server.
        let link = format!("https://{address}/pair#code={}", offer.code);
        let Some(squares) = squares(&link) else {
            return;
        };
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        self.pairing = Pairing::Code {
            code: offer.code,
            ends: offer.ends,
            squares: Arc::new(squares),
            _tick: tick,
        };
        cx.notify();
    }

    /// The pairing part or the page closed, so no code stays behind.
    pub fn cancel_pairing(&mut self, cx: &mut Context<Self>) {
        if let Some(listener) = &self.listener {
            listener.cancel_code();
        }
        self.pairing = Pairing::None;
        self.removing = None;
        cx.notify();
    }

    fn remove(&mut self, device: String, cx: &mut Context<Self>) {
        let Some(listener) = self.listener.clone() else {
            return;
        };
        self.removing = None;
        cx.spawn(async move |this, cx| {
            let removed = cx
                .background_spawn(async move { listener.remove_device(&device) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.notice = removed.err().map(SharedString::from);
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn switch_view(&self, cx: &mut Context<Self>) -> Div {
        let on = self.on();
        let state = match &self.link {
            Link::Off => line("Off. Globe accepts no phones."),
            Link::Busy(doing) => line(*doing),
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
            .child(toggle)
    }

    /// The one next step when something is in the way.
    fn problem_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        let next = match &self.link {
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
        if !matches!(self.link, Link::Ready(_)) {
            return None;
        }
        let pair = button("pair-phone", "Pair a phone")
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| this.pair(cx)));
        let column = div().flex().flex_col().items_start().gap(px(10.));
        Some(match &self.pairing {
            Pairing::None => column.child(pair),
            Pairing::Ended => column.child(line("That code no longer works.")).child(pair),
            Pairing::Paired(name) => column.child(line(format!("{name} is paired."))).child(pair),
            Pairing::Code {
                code,
                ends,
                squares,
                ..
            } => {
                let Link::Ready(address) = &self.link else {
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
        if !self.on() {
            return list.child(line(
                "No phone can connect while this is off. Turn it on to see or remove the phones \
                 you paired.",
            ));
        }
        // It is still starting, or could not.
        if self.listener.is_none() {
            return list;
        }
        let list = list.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Paired phones"),
        );
        if self.devices.is_empty() {
            return list.child(line("None yet."));
        }
        list.children(self.devices.iter().enumerate().map(|(index, device)| {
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
                    .on_click(cx.listener(|this, id: &String, _, cx| this.remove(id.clone(), cx)));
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
        }))
    }
}

impl Render for PhoneAccess {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.listener.as_ref().and_then(|l| l.problem());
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
                "Phones reach this computer over your private Tailscale network. This works while \
                 Globe is open and this computer is awake.",
            ))
            .child(self.switch_view(cx))
            .children(self.problem_view(cx))
            .children(problem.map(|problem| warning(problem.to_owned())))
            .children(self.notice.clone().map(warning))
            .children(self.codex.as_ref().map(|CodexSignIn { phone, at }| {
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
