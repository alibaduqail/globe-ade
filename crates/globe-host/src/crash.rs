//! Writes down where Globe panicked. Nothing leaves the computer.

use globe_engine::saved_file;
use std::{
    backtrace::Backtrace,
    fs, io,
    io::Write,
    panic::{self, Location},
    path::Path,
    sync::{Mutex, PoisonError},
    thread,
};

/// In the data folder. The window and the host each add to it.
pub const FILE: &str = "crash.log";
/// About 20 crashes.
const KEPT: usize = 256 << 10;
const HEADING: &str = "== Globe ";

/// Logs every panic from now on to a file in this folder, also one that a
/// worker recovers from.
pub fn log_to(folder: &Path) {
    let file = folder.join(FILE);
    let earlier = panic::take_hook();
    let one_at_a_time = Mutex::new(());
    panic::set_hook(Box::new(move |panic| {
        {
            let _turn = one_at_a_time.lock().unwrap_or_else(PoisonError::into_inner);
            if let Err(error) = add(&file, &entry(panic.location())) {
                eprintln!("Couldn’t write {}: {error}", file.display());
            }
        }
        earlier(panic);
    }));
}

/// It says that the message was left out, because a panic can quote the text it
/// was working on, and that can be from a thread.
fn entry(place: Option<&Location>) -> String {
    format!(
        "{HEADING}{} · {}\nThread: {}\nPlace: {}\nThe message is left out, because it can quote a thread.\n{}\n",
        env!("CARGO_PKG_VERSION"),
        jiff::Timestamp::now(),
        thread::current().name().unwrap_or("unnamed"),
        place.map_or_else(|| "unknown".to_owned(), Location::to_string),
        Backtrace::force_capture(),
    )
}

/// Adds an entry at the end, and drops the oldest ones once the file is full.
fn add(file: &Path, entry: &str) -> io::Result<()> {
    let mut log = match fs::read(file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    log.push_str(entry);
    while log.len() > KEPT {
        let Some(next) = log[1..].find(HEADING) else {
            break;
        };
        log.drain(..=next);
    }
    let folder = file.parent().unwrap_or(Path::new("."));
    let written = saved_file::prepare(folder, |file| file.write_all(log.as_bytes()))?;
    written.persist(file)?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::{FILE, HEADING, KEPT, add, log_to};
    use globe_core::process::{Leftovers, Limit, capture};
    use std::{
        env, fs,
        os::unix::fs::PermissionsExt,
        path::Path,
        process::{Command, Stdio},
        thread,
        time::Duration,
    };

    const FOLDER: &str = "GLOBE_TEST_CRASH_FOLDER";

    /// Not a test by itself. The one below runs it in a process of its own,
    /// because a panic hook applies to every test in a process.
    #[test]
    #[ignore = "run by the test below"]
    fn crash() {
        let folder = env::var_os(FOLDER).expect("started by the test below");
        log_to(Path::new(&folder));
        let worker = thread::Builder::new().name("Claude Code".into());
        let worker = worker.spawn(|| panic!("a secret from a thread"));
        assert!(worker.unwrap().join().is_err());
    }

    #[test]
    fn a_panic_is_logged_with_its_place_and_without_its_message() {
        let folder = tempfile::tempdir().unwrap();
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .args(["--ignored", "--exact", "crash::tests::crash"])
            .env(FOLDER, folder.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (timeout, limit) = (Duration::from_secs(60), Limit::Complete(0));
        capture(&mut command, timeout, limit, Leftovers::Stop, |_| false).unwrap();

        let file = folder.path().join(FILE);
        let log = fs::read_to_string(&file).unwrap();
        assert_eq!(log.matches(HEADING).count(), 1);
        assert!(log.contains(env!("CARGO_PKG_VERSION")));
        assert!(log.contains("Thread: Claude Code\n"));
        assert!(log.contains("Place: crates/globe-host/src/crash.rs:"));
        assert!(!log.contains("secret"));
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }

    #[test]
    fn a_full_log_drops_its_oldest_entries_whole() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(FILE);
        let entry = |number: usize| format!("{HEADING}{number}\n{}\n", "é".repeat(30_000));
        for number in 0..12 {
            add(&file, &entry(number)).unwrap();
        }
        let log = fs::read_to_string(&file).unwrap();
        assert!(log.len() <= KEPT);
        assert_eq!(log, (8..12).map(entry).collect::<String>());
    }
}
