//! For reading a repository on behalf of another device. Whoever can write to
//! its `.git` folder could otherwise choose a program for Git to run, or a file
//! without an end for it to read: an agent that may edit files but not run
//! commands, for one. Git has many such settings and gets new ones, so none of
//! them is looked for here. The commands that look at files never see the
//! repository's own settings. They get a Git folder that Globe made.
use super::{
    OWNER_ONLY,
    command::{error, run},
    worktree::Checkout,
};
use rustix::{
    fs::{Mode, OFlags},
    process::Pid,
};
use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    fs::{self, File, Permissions},
    io::{Read, Write},
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// The most resident memory one guarded Git command may use.
const MEMORY: u64 = 1 << 30;
/// How often that is looked at.
const LOOK: Duration = Duration::from_millis(50);
/// A list of what to ignore, or of attributes, that is larger is refused.
const RULES_BYTES: u64 = 1 << 20;

const YES_OR_NO: &[&str] = &["true", "false"];
/// The settings without which the answer would be wrong, and what each may be.
/// They describe the disk and the files. None may name a program or a file.
const SETTINGS: [(&str, &[&str]); 9] = [
    ("core.filemode", YES_OR_NO),
    ("core.ignorecase", YES_OR_NO),
    ("core.precomposeunicode", YES_OR_NO),
    ("core.symlinks", YES_OR_NO),
    ("core.autocrlf", &["true", "false", "input"]),
    ("core.eol", &["lf", "crlf", "native"]),
    ("core.sparsecheckout", YES_OR_NO),
    ("sparse.expectfilesoutsideofpatterns", YES_OR_NO),
    ("extensions.objectformat", &["sha1", "sha256"]),
];
/// These name a file of rules. Git gets a copy of it.
const RULES: [&str; 2] = ["core.excludesfile", "core.attributesfile"];

struct Job {
    until: Instant,
    /// A command took too much memory.
    greedy: bool,
    folder: Option<Folder>,
}

thread_local! {
    static JOB: RefCell<Option<Job>> = const { RefCell::new(None) };
}

fn job<T>(use_it: impl FnOnce(&mut Job) -> T) -> Option<T> {
    JOB.with_borrow_mut(|job| job.as_mut().map(use_it))
}

/// Runs `work`, which only reads, within `limit` in total. Its Git commands run
/// nothing that the repository names, and fetch nothing.
///
/// A filter from the user's own Git settings, such as Git LFS, still runs.
/// Without it, every file it handles would look changed.
pub fn guarded<T>(limit: Duration, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    struct Ends;
    impl Drop for Ends {
        fn drop(&mut self) {
            JOB.take();
        }
    }
    if left().is_some() {
        return Err("A guarded Git read is already running on this thread.".into());
    }
    let until = Instant::now()
        .checked_add(limit)
        .ok_or("Invalid Git time limit.")?;
    JOB.set(Some(Job {
        until,
        greedy: false,
        folder: None,
    }));
    let _ends = Ends;
    let result = work();
    match job(|job| job.greedy) {
        Some(true) => Err("Git needs too much memory for this. Look at it on the computer.".into()),
        _ if Instant::now() >= until => Err("Git took too long. Try again.".into()),
        _ => result,
    }
}

/// What is left for the job that runs on this thread, if it is guarded.
pub(super) fn left() -> Option<Duration> {
    job(|job| job.until.saturating_duration_since(Instant::now()))
}

pub(super) fn secure(cmd: &mut Command, dir: &Path, args: &[&OsStr]) -> Result<(), String> {
    // A missing object of a partial clone would be fetched, by a program or
    // from an address that the repository names.
    cmd.env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_GRAFT_FILE", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "");
    // The others only follow names to commits.
    if !matches!(
        args.first().and_then(|name| name.to_str()),
        Some("status" | "diff" | "hash-object")
    ) {
        return Ok(());
    }
    let held = job(|job| job.folder.take()).flatten();
    let folder = match held
        .filter(|folder| folder.of == dir || dir.canonicalize().is_ok_and(|path| path == folder.of))
    {
        Some(folder) => folder,
        None => Folder::new(dir)?,
    };
    cmd.envs(folder.variables.iter().map(|(name, path)| (name, path)));
    // It would write to the index.
    cmd.args(["-c", "diff.autoRefreshIndex=false"]);
    for rules in &folder.rules {
        cmd.arg("-c").arg(rules);
    }
    job(|job| job.folder = Some(folder));
    Ok(())
}

/// The command as it runs for another device. Submodules have settings of their
/// own, and Git looks for changes in one by running itself there. These two only
/// compare their commits.
pub(super) fn arguments<'a>(args: &[&'a OsStr]) -> Vec<&'a OsStr> {
    let more: &[&str] = match args.first().and_then(|name| name.to_str()) {
        Some("status") => &["--ignore-submodules=dirty"],
        Some("diff") => &["--ignore-submodules=dirty", "--submodule=short"],
        _ => &[],
    };
    let options = args.iter().take_while(|&&arg| arg != "--").count();
    let (options, rest) = args.split_at(options);
    let (command, options) = options.split_at(options.len().min(1));
    // The last one counts, so the window's own may not stay.
    let looks_inside = |arg: &&&OsStr| arg.as_bytes().starts_with(b"--ignore-submodules=");
    let mut all = command.to_vec();
    all.extend(more.iter().map(OsStr::new));
    all.extend(options.iter().filter(|arg| !looks_inside(arg)));
    all.extend(rest);
    all
}

/// A Git folder with nothing of the repository but where it is. Git reads the
/// real index, objects and files from there. It goes with the job.
struct Folder {
    /// The checkout it is for.
    of: PathBuf,
    variables: [(&'static str, PathBuf); 4],
    rules: Vec<OsString>,
    _held: TempDir,
}

impl Folder {
    fn new(dir: &Path) -> Result<Self, String> {
        let real = Checkout::open(dir)?;
        let held = tempfile::Builder::new()
            .prefix("globe-git-")
            .permissions(Permissions::from_mode(OWNER_ONLY))
            .tempdir()
            .map_err(|e| format!("Cannot make a folder for Git. {e}"))?;
        let own = held.path().to_owned();
        for name in ["refs", "info"] {
            fs::create_dir(own.join(name)).map_err(|e| e.to_string())?;
        }
        // Before the first commit there is only a branch without one.
        let head = real.head.unwrap_or_else(|| "ref: refs/heads/none".into());
        write(&own.join("HEAD"), head.as_bytes())?;
        // Git takes the name of the hash only from this version on.
        let mut config = "[core]\n\trepositoryformatversion = 1\n".to_owned();
        let known = SETTINGS.map(|(key, _)| key);
        for (key, value) in settings(dir, "bool-or-str", &known)? {
            let may = |(known, may): &(&str, &[&str])| *known == key && may.contains(&&*value);
            if SETTINGS.iter().any(may)
                && let Some((section, name)) = key.split_once('.')
            {
                config.push_str(&format!("[{section}]\n\t{name} = {value}\n"));
            }
        }
        let mut rules = Vec::new();
        for (key, path) in settings(dir, "path", &RULES)? {
            let copy = own.join(&key);
            if copy_rules(&dir.join(path), &copy)? {
                let mut rule = OsString::from(format!("{key}="));
                rule.push(copy);
                rules.push(rule);
            }
        }
        write(&own.join("config"), config.as_bytes())?;
        for name in ["info/exclude", "info/attributes"] {
            copy_rules(&real.common.join(name), &own.join(name))?;
        }
        Ok(Self {
            of: real.root.clone(),
            variables: [
                ("GIT_DIR", own),
                ("GIT_WORK_TREE", real.root),
                ("GIT_INDEX_FILE", real.git_dir.join("index")),
                ("GIT_OBJECT_DIRECTORY", real.common.join("objects")),
            ],
            rules,
            _held: held,
        })
    }
}

/// Those of `keys` that are set anywhere, as Git reads them in this checkout.
/// The last one of a name counts. Nothing reads them again, so what is checked
/// is what counts.
fn settings(dir: &Path, kind: &str, keys: &[&str]) -> Result<Vec<(String, String)>, String> {
    let wanted = format!("^({})$", keys.join("|")).replace('.', r"\.");
    let kind = format!("--type={kind}");
    let ask = ["config", &kind, "-z", "--get-regexp", &wanted];
    let output = run(dir, &ask.map(OsStr::new))?;
    // It exits with 1 when there are none.
    if !output.status.success() && output.status.code() != Some(1) {
        return Err(error(&output));
    }
    let mut found: Vec<(String, String)> = Vec::new();
    for entry in String::from_utf8_lossy(&output.stdout).split_terminator('\0') {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        found.retain(|(held, _)| held != key);
        found.push((key.into(), value.into()));
    }
    Ok(found)
}

/// Whether there is anything to copy.
fn copy_rules(from: &Path, to: &Path) -> Result<bool, String> {
    match read_small(from, RULES_BYTES)? {
        Some(rules) => write(to, &rules).map(|()| true),
        None => Ok(false),
    }
}

/// Nothing if there is no regular file.
pub(super) fn read_small(path: &Path, most: u64) -> Result<Option<Vec<u8>>, String> {
    let Some(file) = open(path, OFlags::empty()) else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    let read = file.take(most + 1).read_to_end(&mut bytes);
    match read {
        Ok(length) if length as u64 <= most => Ok(Some(bytes)),
        Ok(_) => Err(format!("{} is too large.", path.display())),
        Err(e) => Err(format!("Cannot read {}. {e}", path.display())),
    }
}

/// Opens a regular file and waits for no pipe, whatever is there by now.
pub(super) fn open(path: &Path, also: OFlags) -> Option<File> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | also;
    let file = File::from(rustix::fs::open(path, flags, Mode::empty()).ok()?);
    file.metadata().ok()?.is_file().then_some(file)
}

/// Git resolves HEAD before any repository settings apply. Reject non-regular
/// input before spawning it. A process reading a device can allocate hundreds
/// of MiB between samples, and a busy OS can page it out before the next one.
pub(super) fn check_head(checkout: &Path) -> Result<(), String> {
    const INVALID: &str = "Git needs a regular file for the branch or checkout marker.";
    fn control(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Ok(info) if info.is_file() => read_small(path, 16 * 1024)?
                .map(Some)
                .ok_or_else(|| INVALID.into()),
            _ => Err(INVALID.into()),
        }
    }
    let marker = checkout.join(".git");
    let admin = if marker.is_dir() {
        marker
    } else {
        let pointer = control(&marker)?.ok_or(INVALID)?;
        let path = pointer
            .trim_ascii_end()
            .strip_prefix(b"gitdir: ")
            .ok_or(INVALID)?;
        checkout.join(OsStr::from_bytes(path))
    };
    let common = control(&admin.join("commondir"))?.map_or_else(
        || admin.clone(),
        |path| admin.join(OsStr::from_bytes(path.trim_ascii_end())),
    );
    let mut file = admin.join("HEAD");
    for _ in 0..=5 {
        let Some(bytes) = control(&file)? else {
            // An unborn or packed branch has no loose ref.
            return Ok(());
        };
        let Some(name) = bytes.strip_prefix(b"ref:") else {
            return Ok(());
        };
        let name = Path::new(OsStr::from_bytes(name.trim_ascii()));
        if !name.starts_with("refs")
            || !name
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(INVALID.into());
        }
        file = common.join(name);
    }
    Err("Git branch references form a loop or are too deeply nested.".into())
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let file = rustix::fs::open(path, flags, Mode::RUSR | Mode::WUSR);
    file.map_err(std::io::Error::from)
        .and_then(|file| File::from(file).write_all(bytes))
        .map_err(|e| format!("Cannot write {}. {e}", path.display()))
}

/// Says when a command has to end because of its memory. There is no way to set
/// a limit beforehand on a Mac, or anywhere without `unsafe`.
pub(super) fn greedy() -> impl FnMut(Pid) -> bool {
    monitor(MEMORY, LOOK)
}

fn monitor(ceiling: u64, interval: Duration) -> impl FnMut(Pid) -> bool {
    let mut next = Instant::now() + interval;
    move |pid| {
        if Instant::now() < next || left().is_none() {
            return false;
        }
        let greedy = memory(pid).is_some_and(|used| used > ceiling);
        next = Instant::now() + interval;
        job(|job| job.greedy |= greedy);
        greedy
    }
}

/// How much of the computer's memory a process holds now.
fn memory(pid: Pid) -> Option<u64> {
    let pid = pid.as_raw_nonzero();
    let kib = if cfg!(target_os = "linux") {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
        line.trim().strip_suffix(" kB")?.to_owned()
    } else {
        let mut ps = Command::new("/bin/ps");
        ps.args(["-o", "rss=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let limit = crate::process::Limit::Complete(100);
        let leftovers = crate::process::Leftovers::Stop;
        let said = crate::process::capture(&mut ps, LOOK * 20, limit, leftovers, |_| false).ok()?;
        String::from_utf8(said.stdout).ok()?
    };
    Some(kib.trim().parse::<u64>().ok()? * 1024)
}

#[cfg(test)]
pub(super) fn own_folder() -> Option<PathBuf> {
    job(|job| job.folder.as_ref().map(|f| f._held.path().to_owned())).flatten()
}

#[test]
fn a_process_over_the_budget_stops_the_job_even_if_its_result_was_ok() {
    // Exercise the real operating-system sampler with a small budget rather
    // than deliberately making Git allocate over a GiB in the test suite.
    let result = guarded(Duration::from_secs(10), || {
        let mut check = monitor(1, Duration::ZERO);
        assert!(check(rustix::process::getpid()));
        Ok(())
    });
    assert!(result.is_err_and(|why| why.contains("too much memory")));
    assert!(left().is_none());
}
