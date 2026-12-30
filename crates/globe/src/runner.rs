//! One command of the Run panel, on a terminal of its own. Only the panel starts
//! commands. A terminal, unlike a pipe, makes a program write as it does in the
//! user's own one: line by line, in color, and with both streams in order.
use crate::{
    press::Fixed,
    terminal::{
        self,
        rio::{Feed, Program, Pumped, Terminal},
    },
    ui::{self, button},
};
use async_channel::bounded;
use globe_core::{
    git::{Checked, Workspace},
    login_shell,
    runtime::repositories::actions::{Approval, Prepared},
};
use gpui::{prelude::*, *};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    io,
    os::unix::process::ExitStatusExt,
    process::ExitStatus,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

/// Lines kept above the screen.
const LINES: usize = 20_000;
/// How long a command may clean up after Stop.
const GRACE: Duration = Duration::from_secs(5);

/// Held by the worker through process-group cleanup, even if the view goes away.
pub(crate) struct Slot {
    release: async_channel::Sender<()>,
    settle: bool,
}

impl Slot {
    pub(crate) async fn acquire(settle: bool) -> Self {
        type Pool = (async_channel::Sender<()>, async_channel::Receiver<()>);
        fn pool(n: usize) -> Pool {
            let pair = bounded(n);
            for _ in 0..n {
                let _ = pair.0.try_send(());
            }
            pair
        }
        static SETTLE: LazyLock<Pool> = LazyLock::new(|| pool(1));
        static CREATE: LazyLock<Pool> = LazyLock::new(|| pool(4));
        let pool = if settle { &SETTLE } else { &CREATE };
        let _ = pool.1.recv().await;
        Self {
            release: pool.0.clone(),
            settle,
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let _ = self.release.try_send(());
    }
}

/// How a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Succeeded,
    Failed,
    Stopped,
}

type Outcome = io::Result<(End, String)>;

// Stop must signal a live group synchronously. The application may exit before
// the worker looks again.
#[derive(Default)]
struct Control {
    /// When the group is killed, once Stop was pressed.
    kill_at: Option<Instant>,
    limit: Option<Duration>,
    pid: Option<Pid>,
}

#[derive(Clone, Default)]
struct Stop(Arc<Mutex<Control>>);

impl Stop {
    fn control(&self) -> MutexGuard<'_, Control> {
        self.0.lock().expect("run control")
    }

    /// Does what Ctrl+C does, and leaves the command some time. What a shell runs
    /// in the background ends with the shell, as when a terminal closes.
    fn ask(&self) {
        let mut control = self.control();
        control.kill_at.get_or_insert(Instant::now() + GRACE);
        if let Some(pid) = control.pid {
            let _ = kill_process_group(pid, Signal::INT);
        }
    }

    fn kill(&self) {
        let mut control = self.control();
        control.kill_at = Some(Instant::now());
        if let Some(pid) = control.pid {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }

    fn asked(&self) -> bool {
        self.control().kill_at.is_some()
    }

    fn overdue(&self) -> bool {
        self.control()
            .kill_at
            .is_some_and(|at| at <= Instant::now())
    }
}

fn execute(
    cwd: Checked,
    command: String,
    variables: Vec<(String, String)>,
    feed: &mut Feed,
    stop: &Stop,
) -> Outcome {
    let folder = cwd.into_path();
    // The same shell as in Terminal. Once Globe has what its start files set up,
    // it must not read them again: macOS would move its own folders to the front.
    let known = login_shell::variables();
    let mut args = vec!["-c".into(), command];
    if known.is_none() {
        args.insert(0, "-l".into());
    }
    let text = |text: &std::ffi::OsStr| text.to_str().map(str::to_owned);
    let mut all: Vec<_> = known
        .iter()
        .flat_map(|known| known.iter())
        .filter_map(|(name, value)| Some((text(name)?, text(value)?)))
        // The shell was asked without a terminal, and this one has its own kind.
        .filter(|(name, _)| !matches!(name.as_str(), "TERM" | "COLORTERM"))
        .collect();
    all.push(("PWD".into(), folder.display().to_string()));
    all.extend(text(&login_shell::path()).map(|path| ("PATH".into(), path)));
    all.extend(variables);
    let program = Program {
        path: login_shell::program().display().to_string(),
        args,
        folder,
        variables: all,
    };

    let mut control = stop.control();
    if control.kill_at.is_some() {
        return Ok((End::Stopped, "Stopped".into()));
    }
    let started = Instant::now();
    let (mut pty, pid) = feed.start(program)?;
    control.pid = Some(pid);
    let limit = control.limit;
    drop(control);

    let mut timed_out = false;
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    let outcome = loop {
        if limit.is_some_and(|max| started.elapsed() >= max) && !stop.asked() {
            timed_out = true;
            stop.kill();
        } else if stop.overdue() {
            stop.kill();
        }
        match waitid(WaitId::Pid(pid), options) {
            Ok(Some(_)) => break Ok(()),
            Ok(None) => match feed.pump(&mut pty) {
                Ok(Pumped::Some) => {}
                Ok(Pumped::Nothing | Pumped::HungUp) => thread::sleep(Duration::from_millis(20)),
                Err(e) => break Err(e),
            },
            Err(e) => break Err(io::Error::from(e)),
        }
    };
    // Keep the leader's PID reserved through group cleanup, including on normal exit.
    let _ = kill_process_group(pid, Signal::KILL);
    let stopped = {
        let mut control = stop.control();
        control.pid = None;
        control.kill_at.is_some()
    };
    outcome?;
    // Take the last bytes without waiting for a descendant that left the group
    // and still has the terminal open.
    for _ in 0..128 {
        if !matches!(feed.pump(&mut pty), Ok(Pumped::Some)) {
            break;
        }
    }
    let status = pty.child.waitpid().map_err(io::Error::other)?;
    let status = ExitStatus::from_raw(status.unwrap_or_default());
    let took = took(started.elapsed());
    Ok(if timed_out {
        (End::Failed, format!("Timed out after {took}"))
    } else if stopped {
        (End::Stopped, format!("Stopped after {took}"))
    } else if status.success() {
        (End::Succeeded, format!("Succeeded in {took}"))
    } else if let Some(code) = status.code() {
        (
            End::Failed,
            format!("Failed after {took} · exit code {code}"),
        )
    } else {
        (End::Failed, format!("Failed after {took} · {status}"))
    })
}

fn took(time: Duration) -> String {
    match time.as_secs() {
        0 => "under a second".into(),
        1 => "1 second".into(),
        s @ 2..60 => format!("{s} seconds"),
        s => format!("{} min {} s", s / 60, s % 60),
    }
}

/// What the line above the output says about it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Facts {
    scrolled_up: bool,
    dropped: bool,
    address: Option<String>,
}

#[derive(Default)]
pub(crate) struct Runner {
    status: String,
    end: Option<End>,
    stop: Option<Stop>,
    output: Option<Entity<Terminal>>,
    facts: Facts,
}

impl EventEmitter<End> for Runner {}

impl Drop for Runner {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.kill();
        }
    }
}

impl Runner {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(|runner, _| {
            if let Some(stop) = &runner.stop {
                stop.kill();
            }
            async {}
        })
        .detach();
        terminal::follow_size(cx, |runner: &Self| runner.output.clone());
        Self::default()
    }

    pub fn busy(&self) -> bool {
        self.stop.is_some()
    }

    pub fn cancelled() -> Self {
        Self {
            status: "Background setup stopped before launch.".into(),
            end: Some(End::Stopped),
            stop: None,
            output: None,
            facts: Facts::default(),
        }
    }

    pub fn stopped(&self) -> bool {
        self.end == Some(End::Stopped)
    }

    /// Whether Stop was pressed and the command has not ended yet.
    pub fn stopping(&self) -> bool {
        self.stop.as_ref().is_some_and(Stop::asked)
    }

    /// Whether it ran, or tried to.
    pub fn used(&self) -> bool {
        !self.status.is_empty()
    }

    pub fn output(&self) -> Option<&Entity<Terminal>> {
        self.output.as_ref()
    }

    /// Asks the command to end. A second press doesn't wait for it.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(stop) = &self.stop else { return };
        if stop.asked() {
            stop.kill();
        } else {
            stop.ask();
            self.status = "Stopping…".into();
        }
        cx.notify();
    }

    pub fn run(
        &mut self,
        workspace: Workspace,
        command: String,
        variables: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        self.start(
            command,
            None,
            move || {
                Ok(Prepared {
                    folder: workspace.check()?,
                    variables,
                })
            },
            cx,
        );
    }

    pub fn automatic(
        &mut self,
        approval: Approval,
        slot: Slot,
        prepare: impl FnOnce(&Approval) -> Result<Prepared, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.start(
            approval.script().command.clone(),
            Some(slot),
            move || prepare(&approval),
            cx,
        );
    }

    fn start(
        &mut self,
        command: String,
        slot: Option<Slot>,
        prepare: impl FnOnce() -> Result<Prepared, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy() || command.trim().is_empty() {
            return;
        }
        let style = terminal::style(ui::SUNKEN, cx);
        let lines = if slot.is_some() { 2_000 } else { LINES };
        let (mut feed, source) = Feed::new(style.theme, lines);
        let address = source.address.clone();
        let output = Terminal::watch(source, style, cx);
        cx.observe(&output, move |runner, output, cx| {
            // The last words of the command before this one.
            if runner.output.as_ref() != Some(&output) {
                return;
            }
            let output = output.read(cx);
            let facts = Facts {
                scrolled_up: output.scrolled_up(),
                dropped: output.dropped_lines(lines),
                address: address.get().cloned(),
            };
            if runner.facts != facts {
                runner.facts = facts;
                cx.notify();
            }
        })
        .detach();
        self.output = Some(output);
        self.facts = Facts::default();
        self.end = None;
        self.status = "Running…".into();
        let stop = Stop::default();
        if let Some(slot) = &slot {
            stop.control().limit =
                Some(Duration::from_secs(if slot.settle { 600 } else { 43_200 }));
        }
        self.stop = Some(stop.clone());
        let (news, heard) = bounded(1);
        thread::spawn(move || {
            login_shell::wait();
            let ended = prepare()
                .map_err(io::Error::other)
                .and_then(|p| execute(p.folder, command, p.variables, &mut feed, &stop))
                .unwrap_or_else(|e| (End::Failed, format!("Couldn’t run the command. {e}")));
            drop(slot);
            let _ = news.send_blocking(ended);
        });
        cx.spawn(async move |this, cx| {
            if let Ok((end, status)) = heard.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.status = status;
                    this.end = Some(end);
                    this.stop = None;
                    cx.emit(end);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }
}
impl Render for Runner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = match self.end {
            Some(End::Failed) => ui::DANGER,
            Some(End::Succeeded) => ui::GOOD,
            _ => ui::MUTED,
        };
        let Facts {
            scrolled_up,
            dropped,
            address,
        } = self.facts.clone();
        let bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .min_h(px(25.))
            .child(
                div()
                    .debug_selector(|| "run-status".into())
                    .flex_1()
                    .min_w(px(120.))
                    .text_color(color)
                    .child(self.status.clone()),
            )
            .when(scrolled_up, |bar| {
                bar.child(
                    button("run-end", "Go to end")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|runner, _, _, cx| {
                            if let Some(output) = &runner.output {
                                output.update(cx, |output, cx| output.go_to_end(cx));
                            }
                        })),
                )
            })
            // A server that has ended can't be opened.
            .when_some(address.filter(|_| self.busy()), |bar, address| {
                let place = address.split_once("://").map_or("", |(_, place)| place);
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                let bar = bar.child(
                    button("run-preview", "Preview")
                        .small()
                        .tip("Open in Globe’s browser")
                        .acts_on(address.clone())
                        .on_click(|address, window, cx| {
                            window.dispatch_action(
                                Box::new(crate::shell::PreviewAddress(address.clone())),
                                cx,
                            );
                        }),
                );
                bar.child(
                    button("run-open", format!("Open {}", place.trim_end_matches('/')))
                        .small()
                        .tip("Open in your browser")
                        .acts_on(address)
                        .on_click(|address, _, cx| cx.open_url(address)),
                )
            })
            .when_some(self.output.clone(), |bar, output| {
                bar.child(
                    button("run-copy", "Copy all")
                        .small()
                        .name("Copy all output")
                        .acts_on(output.entity_id())
                        .on_click(move |_, _, cx| {
                            let text = output.read(cx).text();
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }),
                )
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(px(12.))
            .child(bar)
            .when(dropped, |s| {
                s.child(
                    div()
                        .debug_selector(|| "run-dropped".into())
                        .text_color(ui::MUTED)
                        .child("Earlier output was dropped. Run keeps the most recent lines."),
                )
            })
            .child(
                div()
                    .debug_selector(|| "run-log".into())
                    .flex_1()
                    .min_h_0()
                    .bg(ui::SUNKEN)
                    .rounded(px(7.))
                    .p(px(9.))
                    .children(self.output.as_ref().map(terminal::screen)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Checked, End, Feed, GRACE, LINES, Runner, Stop, Workspace, execute, login_shell};
    use crate::terminal::rio::Source;
    use gpui_rio::{TerminalColor, TerminalTheme};
    use std::{
        env, fs,
        path::Path,
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    fn checked(project: &Path) -> Checked {
        Workspace::Project(project.to_owned()).check().unwrap()
    }

    fn feed() -> (Feed, Source) {
        let black = TerminalColor { r: 0, g: 0, b: 0 };
        Feed::new(TerminalTheme::new(black, black, [black; 16]), LINES)
    }

    /// Runs `command` to its end. Gives how it ended and what it wrote.
    fn run_in(folder: &Path, command: &str) -> (End, String, Feed) {
        let mut feed = feed().0;
        let (end, status) = execute(
            checked(folder),
            command.into(),
            vec![("ANSWER".into(), "$literal".into())],
            &mut feed,
            &Stop::default(),
        )
        .unwrap();
        (end, status, feed)
    }

    fn wait_for(what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready() {
            assert!(Instant::now() < deadline, "waited for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn commands_use_thread_cwd_environment_and_both_streams() {
        let tmp = tempfile::tempdir().unwrap();
        let command = "printf %s \"$ANSWER\" > result; echo one; echo two >&2; echo three; exit 4";
        let (end, status, feed) = run_in(tmp.path(), command);
        assert_eq!(
            fs::read_to_string(tmp.path().join("result")).unwrap(),
            "$literal"
        );
        assert_eq!(end, End::Failed);
        assert!(status.ends_with("exit code 4"), "{status}");
        assert_eq!(feed.text(), "one\ntwo\nthree");
    }

    #[test]
    fn output_reads_as_it_does_in_a_terminal() {
        let tmp = tempfile::tempdir().unwrap();
        let command = r"printf '1%%\r50%%\r100%%\n\033[32mgreen\033[0m\n'; [ -t 1 ] && echo live";
        assert_eq!(run_in(tmp.path(), command).2.text(), "100%\ngreen\nlive");
    }

    #[test]
    fn long_output_keeps_its_first_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let command = "i=0; while [ $i -lt 9000 ]; do echo line $i of the build; i=$((i+1)); done";
        let text = run_in(tmp.path(), command).2.text();
        assert!(text.len() > 64 * 1024);
        assert!(text.starts_with("line 0 of the build\nline 1 "));
        assert!(text.ends_with("line 8999 of the build"));
    }

    #[test]
    fn the_address_of_a_server_is_found_across_its_colors() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut feed, source) = feed();
        let command =
            r"printf 'http://evil.example\nLocal: http://localhost:\033[1m5173\033[22m/\n'";
        execute(
            checked(tmp.path()),
            command.into(),
            vec![],
            &mut feed,
            &Stop::default(),
        )
        .unwrap();
        assert_eq!(source.address.get().unwrap(), "http://localhost:5173/");
    }

    const FOLDER: &str = "GLOBE_TEST_RUN_FOLDER";

    /// Not a test by itself. The one below runs it in a process of its own,
    /// because the answer of the user's shell belongs to the whole process.
    #[test]
    #[ignore = "run by the test below"]
    fn run() {
        let folder = env::var_os(FOLDER).expect("started by the test below");
        login_shell::learn();
        login_shell::wait();
        let command = "{ uname; printf %s \"$ANSWER $OWN\"; } > result".into();
        let own = vec![("OWN".into(), "space".into())];
        let status = execute(
            checked(Path::new(&folder)),
            command,
            own,
            &mut feed().0,
            &Stop::default(),
        );
        assert_eq!(status.unwrap().0, End::Succeeded);
    }

    #[test]
    fn a_command_finds_what_the_start_files_of_the_shell_set_up() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("tools")).unwrap();
        // It has to win over the system's own.
        let tool = "#!/bin/sh\necho mine\n";
        globe_testing::script(&home.path().join("tools/uname"), tool);
        for file in [".zshrc", ".bashrc"] {
            let setup = "echo Welcome\nexport PATH=\"$HOME/tools:$PATH\" ANSWER=42 OWN=shell\n";
            fs::write(home.path().join(file), setup).unwrap();
        }
        let status = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "runner::tests::run"])
            .env(FOLDER, home.path())
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env_remove("SHELL")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let result = fs::read_to_string(home.path().join("result")).unwrap();
        assert_eq!(result, "mine\n42 space");
    }

    /// Stops `command` once it has made the file `ready`.
    fn stopped(folder: &Path, command: &str, how: impl FnOnce(&Stop) + Send) -> (End, String) {
        let stop = Stop::default();
        thread::scope(|scope| {
            scope.spawn(|| {
                wait_for("the command", || folder.join("ready").exists());
                how(&stop);
            });
            let cwd = checked(folder);
            let mut feed = feed().0;
            let end = execute(cwd, command.into(), vec![], &mut feed, &stop).unwrap();
            (end.0, feed.text())
        })
    }

    #[test]
    fn an_automatic_command_timeout_is_a_failure_not_a_manual_stop() {
        let tmp = tempfile::tempdir().unwrap();
        let stop = Stop::default();
        stop.control().limit = Some(Duration::ZERO);
        let (end, message) = execute(
            checked(tmp.path()),
            "sleep 5".into(),
            vec![],
            &mut feed().0,
            &stop,
        )
        .unwrap();
        assert_eq!(end, End::Failed);
        assert!(message.contains("Timed out"));
    }

    #[test]
    fn stop_ends_the_process_group() {
        let tmp = tempfile::tempdir().unwrap();
        let command = "sleep 60 & echo $! > child; touch ready; wait";
        let (end, _) = stopped(tmp.path(), command, Stop::kill);
        assert_eq!(end, End::Stopped);
        let child = fs::read_to_string(tmp.path().join("child")).unwrap();
        wait_for("the child to end", || {
            let mut ask = Command::new("kill");
            ask.args(["-0", child.trim()])
                .stderr(std::process::Stdio::null());
            !ask.status().unwrap().success()
        });
    }

    #[test]
    fn stop_lets_a_command_clean_up() {
        let tmp = tempfile::tempdir().unwrap();
        let command = "trap 'sleep 0.3; echo tidied; exit' INT; touch ready; while kill -0 $PPID; do sleep 0.1; done";
        let (end, text) = stopped(tmp.path(), command, Stop::ask);
        assert_eq!(end, End::Stopped);
        assert!(text.contains("tidied"), "{text}");
    }

    #[test]
    fn stop_kills_a_command_that_will_not_end() {
        let tmp = tempfile::tempdir().unwrap();
        let command = "trap '' INT TERM; touch ready; while kill -0 $PPID; do sleep 0.1; done";
        let asked = Instant::now();
        let (end, _) = stopped(tmp.path(), command, Stop::ask);
        assert_eq!(end, End::Stopped);
        assert!(asked.elapsed() >= GRACE);
    }

    #[test]
    fn a_command_ends_while_a_process_that_left_its_group_has_the_terminal_open() {
        let tmp = tempfile::tempdir().unwrap();
        let command = "perl -MPOSIX -e 'setsid; open F, q(>up); close F; sleep 60' & \
                       echo $! > child; until [ -e up ]; do kill -0 $PPID || exit 1; sleep 0.05; done; echo done";
        let (end, _, feed) = run_in(tmp.path(), command);
        assert_eq!(end, End::Succeeded);
        assert!(feed.text().contains("done"), "{}", feed.text());
        let child = fs::read_to_string(tmp.path().join("child")).unwrap();
        let killed = Command::new("kill").args(["-9", child.trim()]).status();
        assert!(killed.unwrap().success(), "the child had ended already");
    }

    #[test]
    fn dropping_a_runner_stops_a_shell_that_floods_the_output() {
        let tmp = tempfile::tempdir().unwrap();
        let mut runner = Runner::default();
        let command = "yes running | head -5000; touch ready; while true; do echo running; done";
        let (end, text) = stopped(tmp.path(), command, move |stop| {
            runner.stop = Some(stop.clone());
            drop(runner);
        });
        assert_eq!(end, End::Stopped);
        assert!(text.contains("running"));
    }
}
