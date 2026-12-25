//! One foreground process group per thread. Only the Run panel starts commands.
use crate::press::{Fixed, Press};
use async_channel::{Sender, bounded};
use globe_core::{
    git::{Checked, Workspace},
    login_shell,
};
use gpui::{prelude::*, *};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    io::{self, Read},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

const LIMIT: usize = 64 * 1024;
enum Update {
    Output(Vec<u8>),
    Finished(String),
}

// Stop must signal a live group synchronously. The worker might be blocked
// on output, or the application may exit before its next poll.
#[derive(Default)]
struct Control {
    cancelled: bool,
    pid: Option<Pid>,
}

#[derive(Clone, Default)]
struct Stop(Arc<Mutex<Control>>);

impl Stop {
    fn cancel(&self) {
        let mut control = self.0.lock().expect("run control");
        control.cancelled = true;
        if let Some(pid) = control.pid {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

fn execute(
    cwd: Checked,
    command: String,
    variables: Vec<(String, String)>,
    updates: Sender<Update>,
    stop: Stop,
) -> io::Result<String> {
    let cwd = cwd.into_path();
    let mut control = stop.0.lock().expect("run control");
    if control.cancelled {
        return Ok("Stopped".into());
    }
    let (mut input, output) = io::pipe()?;
    // The same shell as in Terminal. Once Globe has what its start files set up,
    // it must not read them again: macOS would move its own folders to the front.
    let known = login_shell::variables();
    let mut process = Command::new(login_shell::program());
    if let Some(known) = &known {
        process.envs(known.iter().map(|(name, value)| (name, value)));
    } else {
        process.arg("-l");
    }
    let mut process = process
        .args(["-c", &command])
        .current_dir(&cwd)
        .env("PWD", &cwd)
        .env("PATH", login_shell::path())
        .envs(variables)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    let pid = Pid::from_child(&process);
    control.pid = Some(pid);
    drop(control);
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    let mut buffer = [0; 8192];
    let mut drain = || -> io::Result<bool> {
        let available = rustix::io::ioctl_fionread(&input)? as usize;
        if available == 0 {
            return Ok(false);
        }
        let limit = available.min(buffer.len());
        let count = input.read(&mut buffer[..limit])?;
        if count > 0 {
            updates
                .send_blocking(Update::Output(buffer[..count].to_owned()))
                .map_err(|_| io::Error::other("Panel closed"))?;
        }
        Ok(count > 0)
    };
    let outcome = loop {
        match waitid(WaitId::Pid(pid), options) {
            Ok(Some(_)) => break Ok(()),
            Ok(None) => match drain() {
                Ok(false) => thread::sleep(Duration::from_millis(20)),
                Ok(true) => {}
                Err(e) => break Err(e),
            },
            Err(e) => break Err(io::Error::from(e)),
        }
    };
    // Keep the leader's PID reserved through group cleanup, including on normal exit.
    let _ = kill_process_group(pid, Signal::KILL);
    let cancelled = {
        let mut control = stop.0.lock().expect("run control");
        control.pid = None;
        control.cancelled
    };
    let status = process.wait()?;
    outcome?;
    // Drain buffered bytes without waiting for descendants holding an open descriptor.
    for _ in 0..128 {
        if !drain()? {
            break;
        }
    }
    Ok(if cancelled {
        "Stopped".into()
    } else if status.success() {
        "Succeeded".into()
    } else {
        format!("Failed · {status}")
    })
}

#[derive(Default)]
pub(crate) struct Runner {
    output: Vec<u8>,
    status: String,
    stop: Option<Stop>,
    scroll: ScrollHandle,
}

impl Drop for Runner {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.cancel();
        }
    }
}

impl Runner {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(|runner, _| {
            if let Some(stop) = &runner.stop {
                stop.cancel();
            }
            async {}
        })
        .detach();
        Self::default()
    }

    pub fn busy(&self) -> bool {
        self.stop.is_some()
    }

    pub fn run(
        &mut self,
        workspace: Workspace,
        command: String,
        variables: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.busy() || command.trim().is_empty() {
            return;
        }
        self.output.clear();
        self.status = "Running…".into();
        let stop = Stop::default();
        self.stop = Some(stop.clone());
        let (tx, rx) = bounded(32);
        thread::spawn(move || {
            login_shell::wait();
            let status = workspace
                .check()
                .map_err(io::Error::other)
                .and_then(|cwd| execute(cwd, command, variables, tx.clone(), stop))
                .unwrap_or_else(|e| format!("Couldn’t run command. {e}"));
            let _ = tx.send_blocking(Update::Finished(status));
        });
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let result = this.update(cx, |this, cx| {
                    let mut done = false;
                    for msg in std::iter::once(first)
                        .chain(std::iter::from_fn(|| rx.try_recv().ok()))
                        .take(32)
                    {
                        match msg {
                            Update::Output(data) => this.output.extend(data),
                            Update::Finished(status) => {
                                this.status = status;
                                this.stop = None;
                                done = true;
                                break;
                            }
                        }
                    }
                    let discard = this.output.len().saturating_sub(LIMIT);
                    this.output.drain(..discard);
                    this.scroll.scroll_to_bottom();
                    cx.notify();
                    done
                });
                if !matches!(result, Ok(false)) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
            }
        })
        .detach();
        cx.notify();
    }
}
impl Render for Runner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(if self.status.is_empty() {
                        "Output".to_string()
                    } else {
                        self.status.clone()
                    })
                    .when(self.busy(), |row| {
                        row.child(
                            div()
                                .id("run-stop")
                                .debug_selector(|| "run-stop".into())
                                .cursor_pointer()
                                .rounded(px(5.))
                                .bg(rgb(0x56343b))
                                .px(px(10.))
                                .py(px(4.))
                                .child("Stop")
                                .acts_on(Fixed)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(stop) = &this.stop {
                                        stop.cancel();
                                        this.status = "Stopping…".into();
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .id("run-log")
                    .debug_selector(|| "run-log".into())
                    .flex_1()
                    .min_h_0()
                    .bg(rgb(0x141419))
                    .rounded(px(7.))
                    .p(px(9.))
                    .font_family("Menlo")
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .child(String::from_utf8_lossy(&self.output).into_owned()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Checked, Runner, Stop, Update, Workspace, bounded, execute, login_shell};
    use std::{env, fs, path::Path, process::Command};

    fn checked(project: &std::path::Path) -> Checked {
        Workspace::Project(project.to_owned()).check().unwrap()
    }

    #[test]
    fn commands_use_thread_cwd_environment_and_both_streams() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = bounded(8);
        let stop = Stop::default();
        let result = execute(
            checked(tmp.path()),
            "printf %s \"$ANSWER\" > result; echo one; echo two >&2; exit 4".into(),
            vec![("ANSWER".into(), "$literal".into())],
            tx,
            stop,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("result")).unwrap(),
            "$literal"
        );
        assert!(result.contains('4'));
        let mut output = Vec::new();
        while let Ok(Update::Output(bytes)) = rx.try_recv() {
            output.extend(bytes);
        }
        assert!(String::from_utf8_lossy(&output).contains("one\ntwo\n"));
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
        let (tx, _rx) = bounded(8);
        let command = "{ uname; printf %s \"$ANSWER $OWN\"; } > result".into();
        let own = vec![("OWN".into(), "space".into())];
        let status = execute(
            checked(Path::new(&folder)),
            command,
            own,
            tx,
            Stop::default(),
        );
        assert_eq!(status.unwrap(), "Succeeded");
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

    #[test]
    fn stop_ends_the_process_group() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, _rx) = bounded(8);
        let stop = Stop::default();
        let cancel = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(80));
            cancel.cancel();
        });
        let before = std::time::Instant::now();
        assert_eq!(
            execute(
                checked(tmp.path()),
                "sleep 10 & wait".into(),
                vec![],
                tx,
                stop
            )
            .unwrap(),
            "Stopped"
        );
        assert!(before.elapsed().as_secs() < 5);
    }

    #[test]
    fn dropping_a_runner_stops_a_shell_even_when_output_is_blocked() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = bounded(1);
        let stop = Stop::default();
        let mut runner = Runner::default();
        runner.stop = Some(stop.clone());
        let dir = checked(tmp.path());
        let task = std::thread::spawn(move || {
            execute(
                dir,
                "while true; do echo running; done".into(),
                vec![],
                tx,
                stop,
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while rx.is_empty() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(runner);
        while rx.recv_blocking().is_ok() {}
        assert_eq!(task.join().unwrap().unwrap(), "Stopped");
    }
}
