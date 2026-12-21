use async_io::{Async, Timer, block_on};
use futures_lite::{
    future::{FutureExt, try_zip},
    io::{AsyncRead, AsyncReadExt},
};
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    ffi::OsStr,
    io,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

const LIMIT: u64 = 16 * 1024 * 1024;

async fn read(pipe: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(LIMIT + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("Command output exceeds 16 MiB."));
    }
    Ok(bytes)
}

pub(super) fn run(dir: &Path, args: &[&OsStr]) -> Result<Output, String> {
    let mut cmd = Command::new("/usr/bin/git");
    // An inherited Git environment can silently redirect the index or working tree.
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(name);
        }
    }
    cmd.current_dir(dir)
        .env("PWD", dir)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .env("GIT_EDITOR", "false")
        .env("GIT_SSH_COMMAND", "/usr/bin/ssh -o BatchMode=yes")
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "color.ui=false",
        ]);
    if !matches!(
        args.first().and_then(|s| s.to_str()),
        Some("commit" | "merge" | "push")
    ) {
        cmd.args(["-c", "core.hooksPath=/dev/null"]);
    }
    bounded(cmd.args(args), "Git", Duration::from_secs(90))
}

pub(super) fn bounded(cmd: &mut Command, name: &str, timeout: Duration) -> Result<Output, String> {
    let mut child = cmd
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start {name}. {e}"))?;
    let result = block_on(
        async {
            let stdout = Async::new(child.stdout.take().expect("piped stdout"))?;
            let stderr = Async::new(child.stderr.take().expect("piped stderr"))?;
            let (stdout, stderr) = try_zip(read(stdout), read(stderr)).await?;
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(Output {
                        status,
                        stdout,
                        stderr,
                    });
                }
                Timer::after(Duration::from_millis(5)).await;
            }
        }
        .or(async {
            Timer::after(timeout).await;
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{name} timed out. Check the result before retrying."),
            ))
        }),
    );
    result.map_err(|e| {
        let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        let _ = child.wait();
        format!("{name} failed. {e}")
    })
}

pub(super) fn error(output: &Output) -> String {
    let detail = String::from_utf8_lossy(&output.stderr);
    let message = detail
        .lines()
        .find(|s| !s.trim().is_empty())
        .unwrap_or("Git command failed.");
    if message.contains("://") {
        return "Git could not access the remote. Check its URL and your credentials.".to_owned();
    }
    message
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect()
}

pub(super) fn git(dir: &Path, args: &[&OsStr]) -> Result<Vec<u8>, String> {
    let output = run(dir, args)?;
    if !output.status.success() {
        return Err(error(&output));
    }
    Ok(output.stdout)
}

pub(super) fn text(dir: &Path, args: &[&OsStr]) -> Result<String, String> {
    let mut bytes = git(dir, args)?;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    String::from_utf8(bytes).map_err(|_| "This Git name is not valid UTF-8.".into())
}
