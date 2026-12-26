//! What Git runs by itself in a project, as far as an edit to a file can change it.
//!
//! Git starts hooks when it commits, merges and pushes, and a project can keep them
//! among its files. An agent may edit files where it may not run commands, so its edit
//! must not turn into a program that starts without a word. Somebody who may run
//! commands can also change the settings of the repository, and this has no answer to
//! that. It reads which files a hook names, and follows them no further: a hook that
//! starts the tests of the project runs what the agent wrote there.
use super::{
    Change,
    command::{HOOKS, git, text},
    worktree::Checkout,
};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::Read,
    path::{Component, Path, PathBuf},
};

/// Programs that a hook can be a part of. Each reads what to run from a file of the
/// folder that Git works in, whose name begins like this, with or without a dot.
const TOOLS: [&str; 7] = [
    "lefthook",
    "pre-commit-config",
    "huskyrc",
    "husky.config",
    "lintstagedrc",
    "lint-staged.config",
    "simple-git-hooks",
];

/// The hooks that a commit, a merge and a push start.
const STARTED: [&str; 11] = [
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-merge-commit",
    "post-merge",
    "pre-push",
    "post-checkout",
    "post-rewrite",
    "post-index-change",
    "reference-transaction",
];

/// Programs that take from a file what a word such as `test` starts.
const RUNNERS: [(&str, &str); 9] = [
    ("npm", "package.json"),
    ("npx", "package.json"),
    ("pnpm", "package.json"),
    ("yarn", "package.json"),
    ("bun", "package.json"),
    ("bunx", "package.json"),
    ("make", "makefile"),
    ("just", "justfile"),
    ("task", "taskfile.yml"),
];

/// No hook that somebody wrote by hand is longer.
const LONGEST: u64 = 256 * 1024;

/// What Git can start in a project, and with what.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Started {
    /// Files that are a hook, or part of the way to one, once the project has them.
    pub files: BTreeSet<PathBuf>,
    /// Files that a hook of the project reads or starts in the folder that Git works in.
    /// That is so in a thread's copy too, where everything else comes from the project.
    pub called: BTreeSet<PathBuf>,
    /// The hooks that the project has, such as `pre-commit`.
    pub hooks: BTreeSet<String>,
}

impl Started {
    /// Whether everything here was in what somebody was shown.
    pub(super) fn known(&self, shown: &Self) -> bool {
        self.files.is_subset(&shown.files) && self.called.is_subset(&shown.called)
    }
}

/// Paths are in the repository, and in small letters, because a disk can take
/// `.Husky` for `.husky`.
#[derive(Debug, Default)]
pub(super) struct Hooks {
    /// Whatever is in here is a hook, or one starts it.
    folders: Vec<PathBuf>,
    /// The way to a hook, or to a file that can name the hooks: links, folders above
    /// them, and places where nothing is yet.
    ways: BTreeSet<PathBuf>,
    /// There is a hook, so it can be the one of a tool.
    any: bool,
    /// Those that Git starts.
    names: BTreeSet<String>,
    /// Files that they name, from the folder that Git works in.
    paths: BTreeSet<String>,
    /// Names of files that a program in them reads, wherever they are.
    read: BTreeSet<&'static str>,
}

impl Hooks {
    pub fn of(project: &Path) -> Result<Self, String> {
        let root = &Checkout::open(project)?.root;
        let named = folder(root)?;
        let mut hooks = Self::default();
        let mut follow = |path: &Path| {
            let (ways, end) = way(root, path);
            hooks.ways.extend(ways);
            end
        };
        let ends = follow(&named);
        // Husky has Git look in a folder that it makes, whose scripts start those beside it.
        let made = named.file_name().is_some_and(|name| name == "_");
        let beside = made.then(|| named.parent().and_then(&mut follow)).flatten();
        let mut any = false;
        for hook in fs::read_dir(&named).into_iter().flatten().flatten() {
            let sample = hook.path().extension().is_some_and(|ext| ext == "sample");
            any |= !sample;
            follow(&hook.path());
        }
        for file in settings(root) {
            follow(&file);
        }
        // Husky makes one of each kind, and each does nothing without the one beside it.
        let written = named.parent().filter(|_| made).unwrap_or(&named);
        for name in STARTED {
            let hook = written.join(name);
            if made || can_run(&hook) {
                hooks.read(name, &hook);
            }
        }
        hooks.folders = [ends, beside].into_iter().flatten().collect();
        hooks.any = any;
        Ok(hooks)
    }

    fn read(&mut self, name: &str, hook: &Path) {
        // Opening a pipe would wait for somebody to write.
        if !hook.is_file() {
            return;
        }
        let mut text = Vec::new();
        let file = File::open(hook).map(|file| file.take(LONGEST));
        // One that can't be read has a name, at least.
        let _ = file.and_then(|mut file| file.read_to_end(&mut text));
        self.names.insert(name.to_owned());
        let text = String::from_utf8_lossy(&text).to_lowercase();
        let lines = text.lines().filter(|line| !line.trim().starts_with('#'));
        let ends = |c: char| c.is_whitespace() || "\"'`;|&<>,".contains(c);
        for word in lines.flat_map(|line| line.split(ends)) {
            let program = word.trim_start_matches(['$', '(', '{', '@']);
            let program = program.trim_end_matches([')', '}']).rsplit('/').next();
            let runs = |(name, _): &&(&str, &str)| program == Some(*name);
            self.read
                .extend(RUNNERS.iter().find(runs).map(|(_, file)| *file));
            self.paths.extend(path_in(word));
        }
    }

    /// Whether a hook names this file, or a program that reads it.
    fn call(&self, path: &Path) -> bool {
        let path = small(path);
        let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
        self.paths.contains(&*path.to_string_lossy())
            || self.read.contains(name)
            || self.any && of_a_tool(&path)
    }

    fn start(&self, path: &Path) -> bool {
        let path = &small(path);
        let prose = path.extension();
        let prose = prose.is_some_and(|ext| ext == "md" || ext == "txt");
        let within = |folder: &PathBuf| match folder.as_os_str().is_empty() {
            // Git was pointed to the project itself.
            true => STARTED.iter().any(|hook| path == Path::new(hook)),
            false => path.starts_with(folder),
        };
        !prose && self.folders.iter().any(within) || self.ways.contains(path)
    }

    /// Those of these files that Git runs by itself, now or once the project has them.
    pub fn among<'a>(self, files: impl IntoIterator<Item = &'a Change>) -> Started {
        let mut started = Started::default();
        for file in files.into_iter().filter(|file| file.kind != 'D') {
            let path = &file.path;
            if self.start(path) {
                started.files.insert(path.clone());
            }
            if self.call(path) {
                started.called.insert(path.clone());
            }
        }
        started.hooks = self.names;
        started
    }
}

/// The file that this word of a hook can mean, if it is one of the project. A hook starts
/// at the top of the checkout, and often asks for that folder to be sure.
fn path_in(word: &str) -> Option<String> {
    // `X=./check.sh`, and `(./check.sh)`.
    let word = word.rsplit('=').next()?;
    let word = match word.contains("$(") {
        true => word,
        false => word.trim_start_matches('(').trim_end_matches(')'),
    };
    let after = |end: usize| word[end..].split_once('/').map(|(_, path)| path);
    let (path, clear) = match word.rfind(['$', '}', ')']) {
        // `$ROOT/check.sh`, `${ROOT}/check.sh` or the end of `$(…)/check.sh`.
        Some(end) => (after(end)?, true),
        None => (word, false),
    };
    let mut plain = path;
    while let Some(rest) = ["./", "../"].iter().find_map(|up| plain.strip_prefix(up)) {
        plain = rest;
    }
    // `test` is a word of `npm test` too, and `./test` is a file.
    let clear = clear || plain.len() < path.len() || plain.contains(['/', '.']);
    (clear && !plain.is_empty() && !plain.starts_with('/')).then(|| plain.to_owned())
}

#[cfg(unix)]
fn can_run(hook: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    // Git passes over the others.
    fs::metadata(hook).is_ok_and(|hook| hook.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn can_run(hook: &Path) -> bool {
    hook.is_file()
}

/// Whether one of the tools reads this file in the folder that Git works in.
fn of_a_tool(path: &Path) -> bool {
    let path = small(path);
    if path.starts_with(".lefthook") {
        return true;
    }
    let place = path.parent().unwrap_or(Path::new(""));
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let name = name.trim_start_matches('.');
    (place == Path::new("") || place == Path::new(".config"))
        && TOOLS.iter().any(|tool| name.starts_with(tool))
}

/// Where Git looks for the hooks of the project itself.
///
/// A setting such as `.husky` means the folder of that name in the checkout that Git
/// works in. In a thread's copy that would be the agent's.
pub(super) fn folder_of(project: &Path) -> Result<PathBuf, String> {
    folder(&Checkout::open(project)?.root)
}

fn folder(root: &Path) -> Result<PathBuf, String> {
    Ok(root.join(text(root, &HOOKS.map(OsStr::new))?))
}

/// The files that Git reads its settings from here, and those that it would read if they
/// were there.
fn settings(root: &Path) -> Vec<PathBuf> {
    let ask = |args: &[&str]| {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        let said = git(root, &args).unwrap_or_default();
        String::from_utf8_lossy(&said).into_owned()
    };
    let file = |from: &str| Some(root.join(from.strip_prefix("file:")?));
    let read = ask(&["config", "--list", "--show-origin", "--name-only", "-z"]);
    let mut files: BTreeSet<_> = read.split('\0').filter_map(file).collect();
    let included = [
        "config",
        "--show-origin",
        "--type=path",
        "-z",
        "--get-regexp",
        r"^include(if\..*)?\.path$",
    ];
    let included = ask(&included);
    let mut said = included.split('\0');
    while let (Some(from), Some(setting)) = (said.next(), said.next()) {
        // The path is in the file that names it, unless it begins at the root.
        if let (Some(from), Some((_, path))) = (file(from), setting.split_once('\n')) {
            files.insert(from.parent().unwrap_or(root).join(path));
        }
    }
    files.into_iter().collect()
}

/// Goes to `path` as the system does, link by link. Returns each place in `root` on the
/// way, and where it ends if that is in `root`, also if nothing is there.
fn way(root: &Path, path: &Path) -> (Vec<PathBuf>, Option<PathBuf>) {
    let root = small(root);
    let inside = |at: &Path| {
        let at = small(at);
        let at = at.strip_prefix(&root).ok()?;
        (!at.starts_with(".git")).then(|| at.to_owned())
    };
    let steps = |path: &Path| -> Vec<OsString> {
        let steps = path.components().rev();
        steps.map(|step| step.as_os_str().to_owned()).collect()
    };
    let (mut at, mut left) = (PathBuf::new(), steps(path));
    let (mut ways, mut links) = (Vec::new(), 0);
    while let Some(step) = left.pop() {
        match Path::new(&step).components().next() {
            Some(Component::ParentDir) => {
                at.pop();
                continue;
            }
            Some(Component::CurDir) | None => continue,
            Some(_) => at.push(&step),
        }
        ways.extend(inside(&at).filter(|at| !at.as_os_str().is_empty()));
        // As many as Git and the system follow before they give up.
        if links < 40
            && let Ok(to) = fs::read_link(&at)
        {
            links += 1;
            at.pop();
            left.extend(steps(&to));
        }
    }
    (ways, inside(&at))
}

fn small(path: &Path) -> PathBuf {
    path.to_string_lossy().to_lowercase().into()
}

#[cfg(test)]
mod tests;
