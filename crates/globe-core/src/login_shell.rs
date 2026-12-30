//! What the user's own terminal finds. An app opened from the Dock or a launcher
//! starts with a short PATH, without the folders that nvm, cargo or Homebrew add
//! in a shell's start files. So Globe asks their shell once, in the background.
//!
//! Until it answers, and when it can't, the usual install folders and the PATH
//! that Globe was started with have to do.

pub mod managed;

use crate::process::{Leftovers, Limit, capture};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::IsTerminal,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::PermissionsExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

/// A shell that hangs is stopped after this long.
const LIMIT: Duration = Duration::from_secs(60);
/// Work that needs the answer goes on without it after this long. A slow answer
/// still counts for whatever starts later.
const PATIENCE: Duration = Duration::from_secs(10);
const HOMEBREW: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];
const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

type Variables = Vec<(OsString, OsString)>;

struct Folder {
    path: PathBuf,
    /// Without symbolic links, to tell whether it is inside a project.
    real: PathBuf,
}

/// Where to look for a program, first match first.
struct Places {
    home: PathBuf,
    folders: Vec<Folder>,
    /// Installs that are trusted even if a link leads from there into a project.
    usual: Vec<PathBuf>,
    /// Everything the shell exports, if it answered.
    variables: Option<Arc<Variables>>,
}

#[derive(Default)]
struct State {
    places: Option<Arc<Places>>,
    asked: Option<Instant>,
    projects: Vec<PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State {
    places: None,
    asked: None,
    projects: Vec::new(),
});
static ANSWERED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn waiting(&self) -> Option<Duration> {
        PATIENCE.checked_sub(self.asked?.elapsed())
    }
}

/// The user's shell.
pub fn program() -> PathBuf {
    let usual = if cfg!(target_os = "linux") {
        "/bin/bash"
    } else {
        "/bin/zsh"
    };
    env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|shell| shell.is_absolute())
        .unwrap_or_else(|| usual.into())
}

/// Says that a process without a terminal has the variables of one.
const TERMINAL: &str = "GLOBE_FROM_TERMINAL";

/// Whether this process was started from a terminal, or by one of ours that was.
fn from_terminal() -> bool {
    std::io::stdin().is_terminal()
        || std::io::stdout().is_terminal()
        || std::io::stderr().is_terminal()
        || env::var_os(TERMINAL).is_some()
}

/// Has a process that gets no terminal look for programs where this one does.
pub fn pass_on(command: &mut Command) {
    match from_terminal() {
        true => command.env(TERMINAL, "1"),
        false => command.env_remove(TERMINAL),
    };
}

/// A headless controller already has the invoking CLI's PATH. It must not
/// source login files or put a system installation ahead of that selection.
pub fn use_controller_path() {
    let home = env::home_dir().unwrap_or_else(|| "/".into());
    let places = Places::controller(env::var_os("PATH"), &home);
    state().places = Some(Arc::new(places));
}

/// Asks the shell in the background. Asking again picks up what the user has
/// installed since, and keeps the last answer if the shell fails.
pub fn learn() {
    let mut state = state();
    if state.asked.is_some() {
        return;
    }
    state.asked = Some(Instant::now());
    drop(state);
    thread::spawn(|| {
        let home = env::home_dir().unwrap_or_else(|| "/".into());
        // Started from a terminal, Globe already has what that terminal has,
        // such as the Node version picked there.
        let answer = if from_terminal() {
            Some(env::vars_os().collect())
        } else {
            ask(&program(), &home, LIMIT)
        };
        let known = answer.is_some();
        let places = Places::new(answer, env::var_os("PATH"), &home);
        let mut state = self::state();
        if known || state.places.is_none() {
            state.places = Some(Arc::new(places));
        }
        state.asked = None;
        ANSWERED.notify_all();
    });
}

/// Whether [`wait`] would block.
pub fn asking() -> bool {
    state().waiting().is_some()
}

/// Waits for the shell's answer, within limits. Never call it on the UI thread
/// or with a thread locked.
pub fn wait() {
    let state = state();
    if let Some(left) = state.waiting() {
        let _ = ANSWERED.wait_timeout_while(state, left, |state| state.asked.is_some());
    }
}

/// The folders open in Globe. What they hold comes from other people, so none of
/// them can supply a program that Globe starts by itself.
pub fn set_projects(projects: Vec<PathBuf>) {
    state().projects = projects;
}

fn read<T>(look: impl FnOnce(&Places, &[PathBuf]) -> T) -> T {
    let (places, projects) = {
        let state = state();
        (state.places.clone(), state.projects.clone())
    };
    let places = places.unwrap_or_else(|| {
        let home = env::home_dir().unwrap_or_else(|| "/".into());
        Arc::new(Places::new(None, env::var_os("PATH"), &home))
    });
    // A project that holds the home folder says nothing about what is in there.
    let home = env::home_dir().unwrap_or_default();
    let projects: Vec<_> = projects
        .into_iter()
        .filter(|project| !home.starts_with(project))
        .collect();
    look(&places, &projects)
}

/// The PATH for what the user runs in a project: their commands, Git and its hooks.
pub fn path() -> OsString {
    read(|places, _| join(places.folders.iter()))
}

/// The PATH for a CLI that Globe starts. Folders inside a project come last, so
/// that they can't replace the interpreter of the CLI.
pub fn agent_path() -> OsString {
    read(Places::agent_path)
}

/// A program outside every project.
pub fn find(name: &str) -> Option<PathBuf> {
    read(|places, projects| places.find(name, projects))
}

/// Recheck a saved absolute program after the user opens another project
/// or an installer changes the target of a symlink.
pub fn outside_projects(path: &Path, project: &Path) -> bool {
    path.canonicalize().is_ok_and(|real| {
        !path.starts_with(project) && !real.starts_with(project) && !in_project(path, &real)
    })
}

pub(crate) fn in_project(path: &Path, real: &Path) -> bool {
    read(|_, projects| {
        projects
            .iter()
            .any(|p| path.starts_with(p) || real.starts_with(p))
    })
}

/// What the shell exports besides its PATH, if it answered.
pub fn variables() -> Option<Arc<Variables>> {
    read(|places, _| places.variables.clone())
}

fn join<'a>(folders: impl Iterator<Item = &'a Folder>) -> OsString {
    env::join_paths(folders.map(|folder| &folder.path)).expect("folders without a colon")
}

impl Places {
    fn controller(path: Option<OsString>, home: &Path) -> Self {
        Self::from_folders(env::split_paths(&path.unwrap_or_default()), home, None)
    }

    fn new(answer: Option<Variables>, inherited: Option<OsString>, home: &Path) -> Self {
        let inherited = inherited.unwrap_or_default();
        let path = answer.as_ref().and_then(|variables| {
            let (_, path) = variables.iter().find(|(name, _)| name == "PATH")?;
            Some(path.clone())
        });
        let first: Vec<PathBuf> = match &path {
            Some(path) => env::split_paths(path).collect(),
            None => HOMEBREW
                .into_iter()
                .map(PathBuf::from)
                .chain(env::split_paths(&inherited))
                .collect(),
        };
        Self::from_folders(first.into_iter(), home, answer)
    }

    fn from_folders(
        first: impl Iterator<Item = PathBuf>,
        home: &Path,
        answer: Option<Variables>,
    ) -> Self {
        let usual: Vec<PathBuf> = HOMEBREW
            .into_iter()
            .chain(SYSTEM)
            .map(PathBuf::from)
            .chain([home.join(".local/bin")])
            .collect();
        let mut folders: Vec<Folder> = Vec::new();
        for path in first.chain(usual.iter().cloned()) {
            // A relative one would mean another folder in each project.
            if path.is_absolute()
                && !path.as_os_str().as_bytes().contains(&b':')
                && !folders.iter().any(|folder| folder.path == path)
            {
                let real = path.canonicalize().unwrap_or_else(|_| path.clone());
                folders.push(Folder { path, real });
            }
        }
        // These describe the shell that was asked, not the next command.
        let own = ["PATH", "PWD", "OLDPWD", "SHLVL", "TERM", "_"];
        let variables = answer.map(|mut variables| {
            variables.retain(|(name, _)| {
                !crate::credentials::reserved(name) && !own.iter().any(|own| name == own)
            });
            Arc::new(variables)
        });
        Self {
            home: home.to_owned(),
            folders,
            usual,
            variables,
        }
    }

    fn outside(&self, folder: &Folder, projects: &[PathBuf]) -> bool {
        self.usual.contains(&folder.path)
            || !projects
                .iter()
                .any(|root| folder.path.starts_with(root) || folder.real.starts_with(root))
    }

    fn agent_path(&self, projects: &[PathBuf]) -> OsString {
        let (outside, inside): (Vec<_>, Vec<_>) = self
            .folders
            .iter()
            .partition(|folder| self.outside(folder, projects));
        join(outside.into_iter().chain(inside))
    }

    fn find(&self, name: &str, projects: &[PathBuf]) -> Option<PathBuf> {
        self.folders
            .iter()
            .filter(|folder| self.outside(folder, projects))
            .map(|folder| folder.path.join(name))
            .find(|path| {
                fs::metadata(path)
                    .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
                    && (projects.is_empty()
                        || path
                            .canonicalize()
                            .is_ok_and(|real| !projects.iter().any(|root| real.starts_with(root))))
            })
            .or_else(|| managed::fallback(&self.home, name, projects))
    }
}

/// Start files print greetings, so these mark where the answer is.
const START: &[u8] = b"globe-environment-start";
const END: &[u8] = b"globe-environment-end";

/// What the shell exports once it has read the user's start files, as in a new
/// terminal window.
fn ask(shell: &Path, home: &Path, limit: Duration) -> Option<Variables> {
    let name = shell.file_name().and_then(OsStr::to_str);
    let flags: &[&str] = match name {
        // It takes `-l` only by itself, and reads its start file either way.
        Some("tcsh" | "csh") => &["-i", "-c"],
        // With job control on, an interactive shell stops itself if Globe has a
        // terminal that it can't take over. Some Linux desktops leave one behind.
        Some("zsh" | "bash" | "sh" | "dash" | "ksh") => &["-l", "-i", "+m", "-c"],
        _ => &["-l", "-i", "-c"],
    };
    // A login bash skips the file that a new window on Linux reads.
    let first = match name {
        Some("bash") => "[ -r ~/.bashrc ] && . ~/.bashrc; ",
        _ => "",
    };
    // `sh` writes the answer, because fish and Nushell have their own syntax. The
    // quotes keep a shell that repeats the command from printing the marks. PATH
    // goes first by itself, since the `env` of an older macOS has no `-0`.
    let answer = r#"/bin/sh -c 'printf "%s\0PATH=%s\0" globe-"environment"-start "$PATH"; /usr/bin/env -0; printf %s globe-"environment"-end'"#;
    let mut command = Command::new(shell);
    command
        .args(flags)
        .arg(format!("{first}{answer}"))
        .current_dir(home)
        .env("HOME", home)
        .env("PWD", home)
        .env("TERM", "xterm-256color")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = capture(
        &mut command,
        limit,
        Limit::Prefix(4 * 1024 * 1024),
        Leftovers::Stop,
        |_| false,
    )
    .ok()?;
    parse(&output.stdout)
}

fn parse(printed: &[u8]) -> Option<Variables> {
    let at = |mark: &[u8]| printed.windows(mark.len()).rposition(|part| part == mark);
    let answer = printed.get(at(START)? + START.len()..at(END)?)?;
    let variables: Variables = answer
        .split(|&byte| byte == 0)
        .filter_map(|line| {
            let equals = line.iter().position(|&byte| byte == b'=')?;
            let part = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
            (equals > 0).then(|| (part(&line[..equals]), part(&line[equals + 1..])))
        })
        .collect();
    let path = variables.iter().find(|(name, _)| name == "PATH");
    path.is_some_and(|(_, path)| !path.is_empty())
        .then_some(variables)
}

#[cfg(test)]
mod tests;
