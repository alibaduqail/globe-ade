use super::guard;
use crate::{
    login_shell,
    process::{Leftovers, Limit, capture_watched},
};
use std::{
    ffi::{OsStr, OsString},
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(super) const LIMIT: usize = 16 * 1024 * 1024;

/// For the steps nobody watches.
const QUICK: Duration = Duration::from_secs(90);

/// For a large checkout, a first push, or a hook that runs a test suite. The
/// person who waits has a Stop button, so this only ends what they forgot.
pub(super) const LONG: Duration = Duration::from_secs(60 * 60);

/// Lets one thread end the Git command that another one waits for.
#[derive(Clone, Debug, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn now(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// On macOS `/usr/bin/git` looks for the real program on every call, which
/// takes longer than most of the commands themselves. This looks once.
fn program() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        static REAL: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
        let real = REAL.get_or_init(|| {
            let mut find = Command::new("/usr/bin/xcrun");
            let found = bounded(find.args(["-f", "git"]), "xcrun", Duration::from_secs(10)).ok()?;
            let path = String::from_utf8(found.stdout).ok()?;
            found.status.success().then(|| path.trim_end().into())
        });
        // An update of the developer tools can move it while Globe runs.
        if let Some(real) = real.as_ref().filter(|real| real.is_file()) {
            return real.clone();
        }
    }
    "/usr/bin/git".into()
}

/// A folder of Git objects of Globe's own. What a repository has already is only
/// read from there, and what is new goes into this folder.
pub(super) struct Store {
    objects: PathBuf,
    lent: PathBuf,
    /// Another store that is only read.
    borrowed: Option<PathBuf>,
    index: Option<PathBuf>,
}

/// Publish a fresh index beside the destination, even if a previous index
/// was replaced with a link. Keep its timestamp for Git's racy-file check.
fn copy_index(original: &Path, destination: &Path) -> std::io::Result<()> {
    let parent = destination
        .parent()
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut source = guard::open(original, rustix::fs::OFlags::NOFOLLOW)
        .ok_or(std::io::ErrorKind::InvalidData)?;
    let written = source.metadata()?.modified()?;
    std::io::copy(&mut source, temporary.as_file_mut())?;
    temporary.as_file().set_modified(written)?;
    temporary.persist(destination)?;
    Ok(())
}

impl Store {
    /// The store in `folder`, for the repository around `dir`.
    pub fn new(dir: &Path, folder: &Path) -> Result<Self, String> {
        let objects = folder.join("objects");
        fs::create_dir_all(&objects).map_err(|e| e.to_string())?;
        Self::open(dir, folder)
    }

    /// Reading a saved snapshot must never re-create a missing store.
    pub fn open(dir: &Path, folder: &Path) -> Result<Self, String> {
        let objects = folder.join("objects");
        let lent = ["rev-parse", "--git-path", "objects"].map(OsStr::new);
        let lent = dir.join(text(dir, &lent)?);
        Ok(Self {
            objects,
            lent,
            borrowed: None,
            index: None,
        })
    }

    /// Reads from that store too.
    pub fn borrow_from(&mut self, other: &Self) {
        if self.objects != other.objects {
            self.borrowed = Some(other.objects.clone());
        }
    }

    /// The same store with an index of this name, which isn't there yet.
    pub fn with_new_index(&self, name: &OsStr) -> Self {
        let mut index = OsString::from("index-");
        index.push(name);
        let index = self.objects.with_file_name(index);
        // One that was left behind would be read.
        let _ = fs::remove_file(&index);
        Self {
            objects: self.objects.clone(),
            lent: self.lent.clone(),
            borrowed: self.borrowed.clone(),
            index: Some(index),
        }
    }

    /// Puts the index into its place, which can be on another disk.
    pub fn move_index(&self, place: &Path) -> Result<(), String> {
        let Some(index) = &self.index else {
            return Ok(());
        };
        copy_index(index, place).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(index);
        Ok(())
    }

    /// Uses a copy of this index, so that Git reads only the files that changed and
    /// what is staged stays as it is.
    pub fn with_index(mut self, original: &Path) -> Result<Self, String> {
        let copy = self.objects.with_file_name("index");
        copy_index(original, &copy).map_err(|e| e.to_string())?;
        // Git leaves this one if it is ended in the middle.
        let _ = fs::remove_file(copy.with_extension("lock"));
        self.index = Some(copy);
        Ok(self)
    }

    fn lend(&self, cmd: &mut Command) {
        // They have a colon between them, so one in a name is quoted.
        let mut lent = OsString::new();
        for folder in self.borrowed.iter().chain([&self.lent]) {
            lent.push(if lent.is_empty() { "\"" } else { ":\"" });
            for byte in folder.as_os_str().as_bytes() {
                if matches!(byte, b'"' | b'\\') {
                    lent.push("\\");
                }
                lent.push(OsStr::from_bytes(std::slice::from_ref(byte)));
            }
            lent.push("\"");
        }
        cmd.env("GIT_OBJECT_DIRECTORY", &self.objects)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", lent);
        if let Some(index) = &self.index {
            cmd.env("GIT_INDEX_FILE", index);
        }
    }
}

pub(super) fn run(dir: &Path, args: &[&OsStr]) -> Result<Output, String> {
    let mut tries = TRIES;
    loop {
        let output = run_to(dir, args, Limit::Complete(LIMIT))?;
        let worktrees = args.first() == Some(&OsStr::new("worktree")) && !output.status.success();
        if !worktrees || !met_half_made(&String::from_utf8_lossy(&output.stderr), &mut tries) {
            return Ok(output);
        }
    }
}

/// How often to look again at a worktree that another Git is making.
pub(super) const TRIES: u32 = 20;

/// Whether `git worktree` gave up because another one was being made at that moment,
/// as when two agents start together: Git creates the file `commondir` and fills it
/// after that, and every other `git worktree` fails in between. Waits a moment then.
pub(super) fn met_half_made(why: &str, tries: &mut u32) -> bool {
    let met = *tries > 0 && why.contains("failed to read ") && why.contains("/commondir");
    if met {
        *tries -= 1;
        std::thread::sleep(Duration::from_millis(25));
    }
    met
}

/// [`git`] over a store of Globe's own, for no longer than this.
pub(super) fn git_with(
    dir: &Path,
    args: &[&OsStr],
    store: Option<&Store>,
    stop: &Stop,
    within: Duration,
) -> Result<Vec<u8>, String> {
    succeeded(
        run_until(dir, args, stop, within, store, None, Limit::Complete(LIMIT))?,
        args,
    )
}

/// [`run`] for a command that can take minutes, until it ends or is stopped.
pub(super) fn run_long(dir: &Path, args: &[&OsStr], stop: &Stop) -> Result<Output, String> {
    run_hooked(dir, args, stop, None)
}

/// [`run_long`] with the hooks in this folder, or with those that Git finds by itself.
pub(super) fn run_hooked(
    dir: &Path,
    args: &[&OsStr],
    stop: &Stop,
    hooks: Option<&Path>,
) -> Result<Output, String> {
    run_until(dir, args, stop, LONG, None, hooks, Limit::Complete(LIMIT))
}

/// [`run`] for output that is of use without its end.
pub(super) fn run_to(dir: &Path, args: &[&OsStr], limit: Limit) -> Result<Output, String> {
    run_until(dir, args, &Stop::default(), QUICK, None, None, limit)
}

fn run_until(
    dir: &Path,
    args: &[&OsStr],
    stop: &Stop,
    within: Duration,
    store: Option<&Store>,
    hooks: Option<&Path>,
    limit: Limit,
) -> Result<Output, String> {
    let mut cmd = configured(dir, args, store, hooks);
    if guard::left().is_some() {
        guard::secure(&mut cmd, dir, args)?;
        cmd.args(guard::arguments(args));
    } else {
        cmd.args(args);
    }
    capture_to(&mut cmd, "Git", within, stop, limit)
}

pub(super) fn prepared(
    dir: &Path,
    args: &[&OsStr],
    store: Option<&Store>,
    hooks: Option<&Path>,
) -> Command {
    let mut cmd = configured(dir, args, store, hooks);
    cmd.args(args);
    cmd
}

fn configured(dir: &Path, args: &[&OsStr], store: Option<&Store>, hooks: Option<&Path>) -> Command {
    let command = args.first().and_then(|name| name.to_str());
    if runs_hooks(args) || matches!(command, Some("worktree" | "add" | "restore" | "read-tree")) {
        // Hooks, signing and filters such as Git LFS are the user's own programs.
        login_shell::wait();
    }
    let own_ssh = (command == Some("push"))
        .then(|| text(dir, &["config", "--get", "core.sshCommand"].map(OsStr::new)).ok())
        .flatten();
    let mut cmd = Command::new(program());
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
        .env("GIT_SSH_COMMAND", ssh(own_ssh))
        .env("PATH", login_shell::path())
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "color.ui=false",
            // Names in any script as they are, and not as numbers.
            "-c",
            "core.quotepath=false",
            // A signature check would start a repository-selected program.
            "-c",
            "log.showSignature=false",
        ]);
    if let Some(hooks) = hooks {
        let mut set = OsString::from("core.hooksPath=");
        set.push(hooks);
        cmd.arg("-c").arg(set);
    } else if !(runs_hooks(args) || args == HOOKS.map(OsStr::new)) {
        cmd.args(["-c", "core.hooksPath=/dev/null"]);
    }
    if matches!(command, Some("commit" | "merge")) {
        cmd.args(stand_in(dir));
    }
    if let Some(store) = store {
        // Git would put a part of the copied index beside the real one, and refuse
        // some line ends.
        cmd.args(["-c", "core.splitIndex=false", "-c", "core.safecrlf=false"]);
        store.lend(&mut cmd);
    }
    cmd
}

/// Saved trees must be available locally under their original object IDs.
pub(super) fn saved(dir: &Path, args: &[&OsStr], store: Option<&Store>) -> Command {
    let mut cmd = prepared(dir, args, store, None);
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    cmd
}

/// Use the saved attributes for both the file list and the patch. A later
/// edit to .gitattributes cannot turn a saved text diff into a binary one.
pub(super) fn saved_diff(
    dir: &Path,
    args: &[&OsStr],
    store: Option<&Store>,
    tree: &str,
) -> Command {
    let mut cmd = saved(dir, args, store);
    cmd.env("GIT_ATTR_SOURCE", tree);
    cmd
}

/// The setting of a project that Globe made for someone whose name Git didn't
/// know. It is no name itself, because Git would take one in a project's settings
/// over the one that the user gives it later.
pub(super) const STAND_IN: &str = "globe.standin";

/// Who commits in such a project, as far as Git still has nothing to go by.
fn stand_in(dir: &Path) -> Vec<String> {
    let find = r"^(globe\.standin|user\.(name|email))$";
    let find = ["config", "--name-only", "--get-regexp", find];
    let known = text(dir, &find.map(OsStr::new)).unwrap_or_default();
    let has = |key: &str| known.lines().any(|line| line == key);
    if !has(STAND_IN) {
        return Vec::new();
    }
    let name = std::env::var("USER").unwrap_or_else(|_| "me".into());
    let email = format!("{name}@localhost");
    [("user.name", name), ("user.email", email)]
        .into_iter()
        .filter(|(key, _)| !has(key))
        .flat_map(|(key, value)| ["-c".into(), format!("{key}={value}")])
        .collect()
}

/// The repository's own SSH command, which can name a key. Nobody could answer
/// a question from SSH, so it must not ask.
fn ssh(own: Option<String>) -> String {
    let own = own.filter(|command| !command.trim().is_empty());
    let command = own.unwrap_or_else(|| "ssh".into());
    let program = command.split_whitespace().next().unwrap_or_default();
    let program = program.trim_matches(['\'', '"']);
    if program.rsplit('/').next() == Some("ssh") {
        format!("{command} -o BatchMode=yes")
    } else {
        // A script or another client may not take the option.
        command
    }
}

/// Asks where the hooks are, and runs none.
pub(super) const HOOKS: [&str; 3] = ["rev-parse", "--git-path", "hooks"];

fn runs_hooks(args: &[&OsStr]) -> bool {
    matches!(
        args.first().and_then(|s| s.to_str()),
        Some("commit" | "merge" | "push")
    )
}

pub(super) fn bounded(cmd: &mut Command, name: &str, timeout: Duration) -> Result<Output, String> {
    stoppable(cmd, name, timeout, &Stop::default())
}

pub(super) fn stoppable(
    cmd: &mut Command,
    name: &str,
    timeout: Duration,
    stop: &Stop,
) -> Result<Output, String> {
    capture_to(cmd, name, timeout, stop, Limit::Complete(LIMIT))
}

pub(super) fn capture_to(
    cmd: &mut Command,
    name: &str,
    timeout: Duration,
    stop: &Stop,
    limit: Limit,
) -> Result<Output, String> {
    if stop.stopped() {
        return Err("Stopped.".into());
    }
    let timeout = guard::left().map_or(timeout, |left| timeout.min(left));
    if timeout.is_zero() {
        return Err(format!("{name} timed out."));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut greedy = guard::greedy();
    capture_watched(cmd, timeout, limit, Leftovers::Keep, |pid, _| {
        stop.stopped() || greedy(pid)
    })
    .map_err(|e| match stop.stopped() {
        true => "Stopped.".into(),
        false => format!("{name} failed. {e}"),
    })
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
    succeeded(run(dir, args)?, args)
}

/// [`git`] for a command that can take minutes.
pub(super) fn git_long(dir: &Path, args: &[&OsStr], stop: &Stop) -> Result<Vec<u8>, String> {
    succeeded(run_long(dir, args, stop)?, args)
}

pub(super) fn succeeded(output: Output, args: &[&OsStr]) -> Result<Vec<u8>, String> {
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
