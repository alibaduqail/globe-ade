use crate::process::{Leftovers, Limit, capture};
use std::{
    ffi::OsStr,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

const LIMIT: usize = 16 * 1024 * 1024;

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
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    capture(
        cmd,
        timeout,
        Limit::Complete(LIMIT),
        Leftovers::Keep,
        || false,
    )
    .map_err(|e| format!("{name} failed. {e}"))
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

#[cfg(test)]
mod tests {
    use super::bounded;
    use std::{process::Command, time::Duration};

    #[test]
    fn command_result_survives_inherited_stdout_and_stderr() {
        let output = bounded(
            Command::new("/bin/sh").args([
                "-c",
                "sleep 5 & printf result; printf diagnostic >&2; exit 7",
            ]),
            "test",
            Duration::from_secs(2),
        )
        .expect("parent exited with a result");
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, b"result");
        assert_eq!(output.stderr, b"diagnostic");
    }
}
