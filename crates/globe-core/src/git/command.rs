use super::guard;
use crate::process::{Leftovers, Limit, capture_watched};
use std::{
    ffi::OsStr,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

pub(super) const LIMIT: usize = 16 * 1024 * 1024;

pub(super) fn run(dir: &Path, args: &[&OsStr]) -> Result<Output, String> {
    run_to(dir, args, Limit::Complete(LIMIT))
}

pub(super) fn run_to(dir: &Path, args: &[&OsStr], limit: Limit) -> Result<Output, String> {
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
    if !runs_hooks(args) {
        cmd.args(["-c", "core.hooksPath=/dev/null"]);
    }
    let mut time = Duration::from_secs(90);
    if let Some(left) = guard::left()
        && let [command, rest @ ..] = args
    {
        guard::secure(&mut cmd, dir, args)?;
        cmd.arg(command).args(guard::arguments(command)).args(rest);
        time = time.min(left);
    } else {
        cmd.args(args);
    }
    bounded_to(&mut cmd, "Git", time, limit)
}

fn runs_hooks(args: &[&OsStr]) -> bool {
    matches!(
        args.first().and_then(|s| s.to_str()),
        Some("commit" | "merge" | "push")
    )
}

pub(super) fn bounded(cmd: &mut Command, name: &str, timeout: Duration) -> Result<Output, String> {
    bounded_to(cmd, name, timeout, Limit::Complete(LIMIT))
}

fn bounded_to(
    cmd: &mut Command,
    name: &str,
    timeout: Duration,
    limit: Limit,
) -> Result<Output, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    capture_watched(cmd, timeout, limit, Leftovers::Keep, guard::greedy())
        .map_err(|e| format!("{name} failed. {e}"))
}

// A hook can print megabytes, and its reason is at the end.
const LINES: usize = 40;
const BYTES: usize = 4000;

/// Git's reason for refusing a command that ran no hook.
pub(super) fn error(output: &Output) -> String {
    let said = lines(&output.stderr);
    // Progress, such as "Preparing worktree", comes before Git's own reason.
    let reason = said
        .iter()
        .position(|line| line.starts_with("fatal: ") || line.starts_with("error: "));
    explain(&said[reason.unwrap_or(0)..])
}

/// What a command that runs hooks printed. A hook can give its reason on either stream.
fn transcript(output: &Output) -> String {
    let mut said = lines(&output.stdout);
    said.extend(lines(&output.stderr));
    explain(&said)
}

fn explain(said: &[String]) -> String {
    if said.is_empty() {
        "Git command failed.".to_owned()
    } else {
        tail(said)
    }
}

/// Output that is safe to show. Call [`tail`] to bound it: a URL has to be
/// hidden first, or cutting its start off would leave the password.
pub(super) fn lines(output: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(output);
    let mut lines: Vec<_> = text.lines().map(clean).collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let blank = lines.iter().take_while(|line| line.is_empty()).count();
    lines.drain(..blank);
    lines
}

/// The last lines, marked when earlier ones are left out.
pub(super) fn tail(lines: &[String]) -> String {
    let text = lines[lines.len().saturating_sub(LINES)..].join("\n");
    let start = text.ceil_char_boundary(text.len().saturating_sub(BYTES));
    if start > 0 || lines.len() > LINES {
        format!("…\n{}", &text[start..])
    } else {
        text
    }
}

fn clean(line: &str) -> String {
    // A progress line rewrites itself after each carriage return.
    let line = line.trim_end().rsplit('\r').next().unwrap_or_default();
    let mut shown = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // A colour or cursor move ends with a letter or symbol.
                Some('[') => _ = chars.find(|c| ('@'..='~').contains(c)),
                // A title or link ends with a bell or a backslash.
                Some(']') => _ = chars.find(|&c| c == '\x07' || c == '\\'),
                Some('(' | ')') => _ = chars.next(),
                _ => {}
            },
            '\t' => shown.push_str("    "),
            // These reorder the text around them.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {}
            c => shown.push(c),
        }
    }
    hide_url(shown)
}

/// A URL can hold a password, even one with spaces or quotes in it.
fn hide_url(line: String) -> String {
    let Some(at) = line.find("://") else {
        return line;
    };
    let before =
        line[..at].trim_end_matches(|c: char| c.is_ascii_alphanumeric() || "+.-".contains(c));
    // Git quotes a URL and can give its reason after it. A reason can hold an
    // apostrophe, so look for the whole closing mark.
    let rest = &line[at..];
    let close = if rest.ends_with('\'') {
        Some(rest.len() - 1)
    } else {
        rest.rfind("':")
    };
    let after = close
        .filter(|_| before.ends_with('\''))
        .map(|close| &rest[close..]);
    format!("{before}(URL hidden){}", after.unwrap_or_default())
}

pub(super) fn git(dir: &Path, args: &[&OsStr]) -> Result<Vec<u8>, String> {
    let output = run(dir, args)?;
    if !output.status.success() {
        return Err(if runs_hooks(args) {
            transcript(&output)
        } else {
            error(&output)
        });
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
    use super::{bounded, lines, tail};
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

    #[test]
    fn a_url_is_hidden_with_any_password_in_it() {
        for (printed, shown) in [
            (
                "fatal: unable to access 'https://a:b@h/': Couldn't resolve host",
                "fatal: unable to access '(URL hidden)': Couldn't resolve host",
            ),
            (
                "fatal: Authentication failed for 'https://a:b c'd@h/'",
                "fatal: Authentication failed for '(URL hidden)'",
            ),
            ("see https://a:b c@h/x and https://h", "see (URL hidden)"),
            ("'https://h' then https://a:b@h", "'(URL hidden)"),
            // Colour codes can't split the mark that hides a URL.
            ("at https:\u{1b}[0m//a:b@h", "at (URL hidden)"),
            (
                "\u{1b}]8;;https://a:b@h\u{7}link\u{1b}]8;;\u{7} \u{202e}end\u{1b}(B",
                "link end",
            ),
            ("10%\r100%, done\r", "100%, done"),
        ] {
            assert_eq!(lines(printed.as_bytes()), [shown], "{printed:?}");
        }
    }

    #[test]
    fn a_long_line_keeps_its_end() {
        let long = format!("{}é the reason", "é".repeat(100_000));
        let shown = tail(&[long]);
        assert!(shown.starts_with("…\né"));
        assert!(shown.ends_with("é the reason"));
        assert!(shown.len() <= 4004, "{}", shown.len());
    }
}
