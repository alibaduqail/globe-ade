//! One foreground process group per thread. Only the Run panel starts commands.
use async_channel::{Receiver, Sender, bounded};
use gpui::{prelude::*, *};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    io::{self, Read},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const LIMIT: usize = 64 * 1024;
enum Update {
    Output(Vec<u8>),
    Finished(String),
}

fn execute(
    cwd: PathBuf,
    command: String,
    variables: Vec<(String, String)>,
    updates: Sender<Update>,
    stop: Receiver<()>,
) -> io::Result<String> {
    if stop.is_closed() {
        return Ok("Stopped".into());
    }
    let (mut input, output) = io::pipe()?;
    let mut process = Command::new("/bin/zsh")
        .args(["-lc", &command])
        .current_dir(&cwd)
        .env("PWD", &cwd)
        .envs(variables)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    let pid = Pid::from_child(&process);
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
        if stop.is_closed() {
            break Ok(true);
        }
        match waitid(WaitId::Pid(pid), options) {
            Ok(Some(_)) => break Ok(false),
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
    let status = process.wait()?;
    // Drain buffered bytes without waiting for descendants holding an open descriptor.
    for _ in 0..128 {
        if !drain()? {
            break;
        }
    }
    Ok(if outcome? {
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
    stop: Option<Sender<()>>,
    scroll: ScrollHandle,
}

impl Runner {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self::default()
    }

    pub fn busy(&self) -> bool {
        self.stop.is_some()
    }

    pub fn run(
        &mut self,
        cwd: PathBuf,
        target: Option<globe_core::git::Target>,
        command: String,
        variables: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.busy() || command.trim().is_empty() {
            return;
        }
        self.output.clear();
        self.status = "Running…".into();
        let (cancel, stop) = bounded(1);
        self.stop = Some(cancel);
        let (tx, rx) = bounded(32);
        thread::spawn(move || {
            let status = target
                .as_ref()
                .map_or(Ok(cwd), globe_core::git::validate)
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
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(stop) = &this.stop {
                                        stop.close();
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
    use super::{Update, bounded, execute};
    #[test]
    fn commands_use_thread_cwd_environment_and_both_streams() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = bounded(8);
        let (_cancel, stop) = bounded(1);
        let result = execute(
            tmp.path().into(),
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
    #[test]
    fn stop_ends_the_process_group() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, _rx) = bounded(8);
        let (cancel, stop) = bounded(1);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(80));
            cancel.close();
        });
        let before = std::time::Instant::now();
        assert_eq!(
            execute(
                tmp.path().into(),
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
}
