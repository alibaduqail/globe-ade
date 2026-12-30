//! What the tests of both crates share.

#![cfg_attr(test, allow(clippy::disallowed_methods))]

use std::{
    fs::{self, Permissions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Match Globe's profile permissions even when the test shell allows group writes.
pub fn make_private(path: impl AsRef<Path>) {
    let mode = if path.as_ref().is_dir() { 0o700 } else { 0o600 };
    fs::set_permissions(path, Permissions::from_mode(mode)).expect("make fixture private");
}

/// Handoffs reject owner-only additions. Model a normal project file even under umask 077.
pub fn make_shareable(path: impl AsRef<Path>) {
    fs::set_permissions(path, Permissions::from_mode(0o644)).expect("set fixture file mode");
}

/// The optional protocol checks use the fork's own scripts and TypeScript dependencies.
pub fn t3_script(name: &str) -> PathBuf {
    let scripts = std::env::var_os("T3_NATIVE_SCRIPTS")
        .expect("Set T3_NATIVE_SCRIPTS to the fork's apps/native/scripts directory");
    Path::new(&scripts)
        .join(name)
        .canonicalize()
        .expect("T3 verification script")
}

/// Writes a shell script that can be run at `path`, replacing the one before it.
///
/// Tests start processes in parallel, and each one holds a copy of every open file
/// until it runs its own program. A script opened for writing here could still be open
/// in one of them, and Linux won't run a file in that state ("Text file busy"). So
/// another process writes it, and it is read-only, so that editing it in place fails on
/// macOS too.
///
/// # Panics
///
/// If the script is empty or can't be written.
pub fn script(path: &Path, source: &str) {
    let draft = path.with_added_extension("draft");
    // It leaves after the last byte, and doesn't wait for the pipe to close. On macOS a
    // process that another test starts at this moment can hold the pipe open.
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"exec head -c "$1" > "$0""#])
        .arg(&draft)
        .arg(source.len().to_string())
        .stdin(Stdio::piped())
        .spawn()
        .expect("start the script writer");
    let mut input = writer.stdin.take().expect("piped input");
    input
        .write_all(source.as_bytes())
        .expect("write the script");
    drop(input);
    let status = writer.wait().expect("wait for the script writer");
    assert!(status.success(), "could not write {}", path.display());
    fs::set_permissions(&draft, Permissions::from_mode(0o500)).expect("make it executable");
    fs::rename(&draft, path).expect("put the script in place");
}

/// Shell text that waits until `file` is there. `file` is a word of the shell, so quote
/// a path that can have spaces.
///
/// It gives up once the program that started the script is gone. Globe ends its agents
/// when it lets go of them, but a test program can end before that, and then nobody would
/// ever write the file.
#[must_use]
pub fn until(file: &str) -> String {
    format!("while ! test -e {file}; do kill -0 $PPID 2>/dev/null || exit 1; sleep 0.01; done")
}

#[cfg(test)]
mod tests {
    use super::{script, until};
    use std::{
        fs,
        process::Command,
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn a_new_script_runs_while_other_tests_start_processes() {
        let dir = tempfile::tempdir().expect("folder");
        let done = AtomicBool::new(false);
        let results: Vec<_> = thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        let _ = Command::new("/usr/bin/true").status();
                    }
                });
            }
            let start = Instant::now();
            let results = (0..)
                .take_while(|_| start.elapsed() < Duration::from_secs(1))
                .map(|i| {
                    let path = dir.path().join(format!("agent {i}"));
                    script(&path, "#!/bin/sh\nexit 3\n");
                    Command::new(path).status().map(|status| status.code())
                })
                .collect();
            done.store(true, Ordering::Relaxed);
            results
        });
        assert!(!results.is_empty());
        for result in results {
            assert_eq!(result.expect("run the script"), Some(3));
        }
    }

    #[test]
    fn a_script_is_replaced_whole_and_never_edited_in_place() {
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("agent");
        script(&path, "#!/bin/sh\nexit 1\n");
        assert!(fs::write(&path, "#!/bin/sh\nexit 2\n").is_err());
        script(&path, "#!/bin/sh\nexit 3\n");
        let status = Command::new(&path).status().expect("run the script");
        assert_eq!(status.code(), Some(3));
        assert_eq!(fs::read_dir(dir.path()).expect("list").count(), 1);
    }

    #[test]
    fn a_script_that_waits_ends_with_the_program_that_started_it() {
        let dir = tempfile::tempdir().expect("folder");
        let (path, pid) = (dir.path().join("waits"), dir.path().join("pid"));
        script(
            &path,
            &format!(
                "#!/bin/sh\necho $$ > \"$0-pid\"\nmv \"$0-pid\" \"$1\"\n{}\n",
                until("never")
            ),
        );
        let mut starter = Command::new("/bin/sh")
            .args(["-c", r#""$0" "$1" & wait"#])
            .args([&path, &pid])
            .spawn()
            .expect("start");
        let wait = |what: &str, done: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !done() {
                assert!(start.elapsed() < Duration::from_secs(20), "{what}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait("the script starts", &|| pid.exists());
        let pid = fs::read_to_string(&pid).expect("the script's number");
        let runs = || {
            let signal = Command::new("kill").args(["-0", pid.trim()]).output();
            signal.expect("ask for the script").status.success()
        };
        assert!(runs());
        starter.kill().expect("kill the starter");
        starter.wait().expect("wait for the starter");
        wait("the script ends", &|| !runs());
    }
}
