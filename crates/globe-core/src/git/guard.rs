//! For reading a repository on behalf of another device. Whoever can write to
//! `.git/config` could otherwise choose a program for Git to run: an agent that
//! may edit files but not run commands, for one.
use super::command::{error, run};
use std::{
    cell::Cell,
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

thread_local! {
    static UNTIL: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Runs `job`, which only reads, within `limit` in total. Its Git commands run
/// nothing that the repository names, and fetch nothing.
///
/// A filter from the user's own Git settings, such as Git LFS, still runs.
/// Without it, every file it handles would look changed.
pub fn guarded<T>(limit: Duration, job: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    struct Ends;
    impl Drop for Ends {
        fn drop(&mut self) {
            UNTIL.set(None);
        }
    }
    let until = Instant::now() + limit;
    UNTIL.set(Some(until));
    let _ends = Ends;
    job().map_err(|why| match Instant::now() < until {
        true => why,
        false => "Git took too long. Try again.".into(),
    })
}

/// What is left for the job that runs on this thread, if it is guarded.
pub(super) fn left() -> Option<Duration> {
    UNTIL.get().map(|until| until - Instant::now().min(until))
}

/// `diff.external`, `textconv`, hooks, the pager and `core.fsmonitor` are off
/// for every command, by its arguments. This turns off the rest.
pub(super) fn secure(cmd: &mut Command, dir: &Path, args: &[&OsStr]) -> Result<(), String> {
    // A missing object of a partial clone would be fetched, by a program or
    // from an address that the repository names.
    cmd.env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none");
    if !matches!(args.first(), Some(&name) if name == "status" || name == "diff") {
        return Ok(());
    }
    // As variables, because an argument can't name a filter with "=" in it.
    let mut count = 0;
    for name in filters(dir)? {
        for (key, value) in [("clean", ""), ("process", ""), ("required", "false")] {
            let mut full = OsString::from("filter.");
            full.push(&name);
            full.push(".");
            full.push(key);
            cmd.env(format!("GIT_CONFIG_KEY_{count}"), full)
                .env(format!("GIT_CONFIG_VALUE_{count}"), value);
            count += 1;
        }
    }
    cmd.env("GIT_CONFIG_COUNT", count.to_string());
    Ok(())
}

/// Submodules have settings of their own, and Git looks for changes in one by
/// running itself there. These two only compare their commits.
pub(super) fn arguments(command: &OsStr) -> &'static [&'static str] {
    match command.to_str() {
        Some("status") => &["--ignore-submodules=dirty"],
        Some("diff") => &["--ignore-submodules=dirty", "--submodule=short"],
        _ => &[],
    }
}

/// The filters that the repository's own settings define or change.
fn filters(dir: &Path) -> Result<Vec<OsString>, String> {
    let output = run(
        dir,
        &[
            "config",
            "--show-scope",
            "--name-only",
            "-z",
            "--get-regexp",
            r"^(filter|lfs\.extension)\.",
        ]
        .map(OsStr::new),
    )?;
    // It exits with 1 when there are none.
    if !output.status.success() && output.status.code() != Some(1) {
        return Err(error(&output));
    }
    let mut fields = output.stdout.split(|&b| b == 0);
    let mut names = Vec::new();
    while let (Some(scope), Some(key)) = (fields.next(), fields.next()) {
        if matches!(scope, b"system" | b"global") {
            continue;
        }
        // Git LFS runs its extensions, so it is as good as defined here.
        let name = match key.strip_prefix(b"filter.") {
            Some(rest) => match rest.iter().rposition(|&b| b == b'.') {
                Some(end) => &rest[..end],
                None => continue,
            },
            None => b"lfs",
        };
        let name = OsStr::from_bytes(name).to_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}
