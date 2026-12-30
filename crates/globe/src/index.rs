//! Reads a project folder into the files worth showing and the references between them.
//!
//! References are matched as text, so this follows ordinary code and not every construct a compiler
//! accepts. A reference only becomes a link when it resolves to a listed file.

mod turn;

use crate::files::Listing;
use regex::{Captures, Regex};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File, Metadata},
    io::Read as _,
    mem,
    os::unix::fs::MetadataExt as _,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime},
};

/// The most files a snapshot lists.
const MAX_FILES: usize = 320;
/// How much of each file is searched for references.
const MAX_SOURCE_BYTES: u64 = 128 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    /// Paths relative to the scanned folder, sorted.
    pub files: Vec<PathBuf>,
    /// Indices into `files`, from the file that holds the reference to the file it names.
    pub links: Vec<(usize, usize)>,
    /// How many files are in scope, including any that didn't fit or are now missing.
    pub total: usize,
    /// Whether part of the folder or its references could not be scanned.
    pub limited: bool,
    /// On a saved turn's map, the indices of the files changed during that turn.
    pub changed: Option<BTreeSet<usize>>,
}

/// What each file references, and the state of the file it was read from.
type Sources = HashMap<PathBuf, (Option<Stamp>, Source)>;

/// A project folder, and what earlier scans found written in its files.
///
/// Only the text of a file is remembered. Every scan resolves the references again, because they
/// depend on more than the files that changed.
pub(crate) struct Index {
    root: PathBuf,
    sources: Sources,
}

impl Index {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            sources: HashMap::new(),
        }
    }

    /// Picks files from the list of the folder and links the ones that reference each other.
    ///
    /// Files that cannot be read are listed without links.
    pub(crate) fn scan(&mut self, listing: &Listing) -> Snapshot {
        let (files, total) = pick(listing);
        let mut known = mem::take(&mut self.sources);
        for path in &files {
            if let Some(language) = Language::of(path)
                && let Some(source) = read(&self.root.join(path), language, known.remove(path))
            {
                self.sources.insert(path.clone(), source);
            }
        }
        let links = links(&files, &self.sources, |_, _| true);
        Snapshot {
            files,
            links,
            total,
            limited: listing.limit().is_some(),
            changed: None,
        }
    }
}

/// Scans `root` with nothing remembered.
#[cfg(test)]
pub(crate) fn scan(root: &Path) -> Result<Snapshot, String> {
    Ok(Index::new(root.to_owned()).scan(&Listing::of(root)?))
}

/// Identifies one state of a file's contents.
///
/// The change time is here because a tool can set the modification time back, but not this one.
#[derive(PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    /// Returns nothing if a write after `now` could leave the file with the same stamp.
    fn settled(file: &Metadata, now: SystemTime) -> Option<Self> {
        let stamp = Self::of(file);
        let (seconds, nanos) = stamp.modified.max(stamp.changed);
        // Some file systems only store whole seconds. The others follow the kernel's clock tick.
        let tick = if stamp.modified.1 == 0 || stamp.changed.1 == 0 {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(20)
        };
        let written = Duration::new(seconds.try_into().ok()?, nanos.try_into().ok()?);
        let now = now.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        (written + tick < now).then_some(stamp)
    }

    fn of(file: &Metadata) -> Self {
        Self {
            device: file.dev(),
            inode: file.ino(),
            size: file.size(),
            modified: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
        }
    }
}

/// Reads the references in a file, unless `known` still describes it.
fn read(
    path: &Path,
    language: Language,
    known: Option<(Option<Stamp>, Source)>,
) -> Option<(Option<Stamp>, Source)> {
    if let Some((Some(stamp), _)) = &known
        && *stamp == Stamp::of(&fs::metadata(path).ok()?)
    {
        return known;
    }
    // Take the time and the stamp before the text. A write that lands in between then leaves a
    // stamp that no longer matches, so the next scan reads the file again.
    let now = SystemTime::now();
    let file = File::open(path).ok()?;
    let stamp = Stamp::settled(&file.metadata().ok()?, now);
    Some((stamp, parse_file(file, language)?))
}

fn parse_file(file: File, language: Language) -> Option<Source> {
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_BYTES).read_to_end(&mut bytes).ok()?;
    Some(Source::parse(language, &String::from_utf8_lossy(&bytes)))
}

/// Folders that hold dependencies or build output even when no ignore file names them.
const NOISY_FOLDERS: &[&str] = &[
    "__pycache__",
    "bower_components",
    "coverage",
    "DerivedData",
    "dist",
    "node_modules",
    "Pods",
    "site-packages",
    "target",
    "vendor",
    "venv",
];
const GENERATED_SUFFIXES: &[&str] = &[
    ".lock",
    ".map",
    ".min.css",
    ".min.js",
    ".snap",
    "-lock.json",
    "-lock.yaml",
];
#[rustfmt::skip]
const BINARY_EXTENSIONS: &[&str] = &[
    "7z", "a", "avif", "bin", "bmp", "bz2", "class", "dat", "db", "dll", "dmg", "docx", "dylib",
    "eot", "exe", "flac", "gif", "gz", "heic", "icns", "ico", "jar", "jpeg", "jpg", "lockb", "m4a",
    "mkv", "mov", "mp3", "mp4", "o", "ogg", "otf", "parquet", "pdf", "png", "pptx", "psd", "pyc",
    "rar", "rlib", "so", "sqlite", "sqlite3", "tar", "tgz", "tiff", "ttf", "wasm", "wav", "webm",
    "webp", "woff", "woff2", "xlsx", "xz", "zip", "zst",
];
#[rustfmt::skip]
const SECRET_EXTENSIONS: &[&str] = &[
    "env", "jks", "kdbx", "key", "keystore", "p12", "p8", "pem", "pfx", "ppk", "tfstate", "tfvars",
];
/// Names that hold secrets unless the file is source code.
#[rustfmt::skip]
const SECRET_STEMS: &[&str] = &[
    "credentials", "id_dsa", "id_ecdsa", "id_ed25519", "id_rsa", "secret", "secrets",
    "service-account", "service_account", "serviceaccountkey",
];
/// Whole names, for settings of tools that hold a password or a token.
#[rustfmt::skip]
const SECRET_NAMES: &[&str] = &[
    ".dev.vars", ".envrc", ".git-credentials", ".netrc", ".npmrc", ".pgpass", ".pypirc",
    "terraform.tfstate.backup",
];
/// What a file with one of those stems is instead: code about secrets, a picture of
/// one, or the half of a key that everyone may have.
#[rustfmt::skip]
const HARMLESS_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "cs", "dart", "ex", "exs", "go", "h", "hpp", "java", "kt", "lua", "php",
    "pub", "rb", "scala", "sh", "sql", "swift", "tf", "zig",
];

/// The same path exclusions apply to the saved file list and both maps.
pub(crate) fn map_path_allowed(path: &Path) -> bool {
    // Saved paths have not been through Listing's screen for unprintable names.
    path.to_str()
        .is_some_and(|s| !s.is_empty() && !s.contains(char::is_control))
        && path.components().all(|part| {
            let Component::Normal(name) = part else {
                return false;
            };
            let name = name.to_string_lossy();
            !name.starts_with('.') && !NOISY_FOLDERS.contains(&&*name)
        })
        && is_listed(path)
}

fn eligible(listing: &Listing) -> impl Iterator<Item = &PathBuf> {
    listing
        .paths
        .iter()
        .filter(|path| map_path_allowed(path) && !listing.links.contains_key(*path))
}

/// Returns the sorted files to show, and how many there were to pick from.
fn pick(listing: &Listing) -> (Vec<PathBuf>, usize) {
    let mut files: Vec<_> = eligible(listing).collect();
    let total = files.len();
    if total > MAX_FILES {
        // Code comes before data, and files near the root come before deep ones. The folders at
        // the root take turns, so that each of them is on the map.
        files.sort_by_cached_key(|path| {
            (
                Language::of(path).is_none(),
                path.components().count(),
                *path,
            )
        });
        let mut turns = HashMap::new();
        files.sort_by_cached_key(|path| {
            let is_data = Language::of(path).is_none();
            let part = path.parent().and_then(|folder| folder.iter().next());
            let turn = turns.entry((is_data, part)).or_insert(0);
            *turn += 1;
            (is_data, *turn)
        });
        files.truncate(MAX_FILES);
    }
    files.sort();
    (files.into_iter().cloned().collect(), total)
}

/// Whether a file is a key or a list of passwords, going by its name.
pub(crate) fn names_a_secret(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
    let example = ["example", "sample", "template"];
    if example.iter().any(|word| name.contains(word)) {
        return false;
    }
    let known = SECRET_STEMS.contains(&stem)
        || stem.starts_with("client_secret")
        || (extension.is_empty() && stem.starts_with("id_rsa"));
    let harmless = HARMLESS_EXTENSIONS.contains(&extension)
        || BINARY_EXTENSIONS.contains(&extension)
        || Language::of(path).is_some();
    // `.env.local`, `.env-prod` and `.ENV` are read like `.env`.
    let settings = name.strip_prefix(".env");
    let settings =
        settings.is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-', '_']));
    settings
        || SECRET_NAMES.contains(&&*name)
        || SECRET_EXTENSIONS.contains(&extension)
        || (known && !harmless)
}

fn is_listed(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    let (_, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
    let is_generated = GENERATED_SUFFIXES
        .iter()
        .any(|suffix| name.ends_with(suffix));
    !names_a_secret(path) && !is_generated && !BINARY_EXTENSIONS.contains(&extension)
}

/// A kind of file that can reference other files.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Rust,
    Python,
    /// JavaScript, TypeScript, and the component files that embed them.
    Script,
    Style,
    Html,
    Markdown,
    /// `Cargo.toml`.
    Manifest,
}

impl Language {
    fn of(path: &Path) -> Option<Self> {
        if path.file_name()? == "Cargo.toml" {
            return Some(Self::Manifest);
        }
        Some(match path.extension()?.to_str()? {
            "rs" => Self::Rust,
            "py" | "pyi" => Self::Python,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" => {
                Self::Script
            }
            "css" | "scss" | "less" => Self::Style,
            "html" | "htm" => Self::Html,
            "md" | "mdx" => Self::Markdown,
            _ => return None,
        })
    }

    /// What a reference may leave out of the file name it stands for.
    ///
    /// A suffix that starts with `/` names a file inside the referenced folder.
    fn suffixes(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &[".rs", "/mod.rs"],
            Self::Python => &["/__init__.py", ".py", ".pyi"],
            #[rustfmt::skip]
            Self::Script => &[
                "", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".mts", ".cts", ".d.ts", ".vue",
                ".svelte", ".json", "/index.ts", "/index.tsx", "/index.js", "/index.jsx",
            ],
            Self::Style => &["", ".css", ".scss", ".less"],
            Self::Html | Self::Markdown => &[""],
            Self::Manifest => &["", "/Cargo.toml"],
        }
    }
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the pattern is valid")
}

// Most patterns below also match comments and strings, without capturing anything. That consumes
// them, so a reference that is commented out or quoted is never captured.

static SCRIPT_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?x)
        //[^\n]* | /\*[\s\S]*?\*/ | `(?:\\[\s\S]|[^`\\])*`
        | \b(?:from|import|require)\s*\(?\s*["'](\.{1,2}(?:/[^"'\n]*)?)["']
        | "(?:\\.|[^"\\\n])*" | '(?:\\.|[^'\\\n])*'"#,
    )
});
static STYLE_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?x)
        /\*[\s\S]*?\*/ | (?m:^)\s*//[^\n]*
        | (?:@import\s+(?:url\(\s*)? | @(?:use|forward)\s+ | \burl\(\s*)["']?([^"'()\s;]+)"#,
    )
});
static HTML_REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"<!--[\s\S]*?-->|\b(?:src|href)\s*=\s*["']([^"']+)"#));
/// Links, and code spans that start with a path such as `scripts/build.sh --release`.
static MARKDOWN_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?x)
        ```[\s\S]*?``` | <!--[\s\S]*?-->
        | `([\w.-]+(?:/[\w.-]+)+)(?:\s[^`\n]*)?` | `[^`\n]+`
        | \][(:]\s*<?([^)\s>]+)",
    )
});
static MANIFEST_REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"#[^\n]*|\bpath\s*=\s*"([^"]+)""#));

static MANIFEST_COMMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"#[^\n]*"));
static MANIFEST_WORKSPACE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?m)^\s*(members|exclude)\s*=\s*\[([^\]]*)\]"));

static PYTHON_NOISE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#""""[\s\S]*?"""|'''[\s\S]*?'''|#[^\n]*"#));
static PYTHON_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?mx)^[\ \t]*(?:
        from\s+(?<dots>\.*)(?<module>[\w.]*)\s+import\s*(?<names>\([^)]*\)|[^\n;]+)
        | import\s+(?<modules>[^\n;]+))",
    )
});

static RUST_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r###"(?x)
        //[^\n]* | /\*[\s\S]*?\*/
        | (?:\binclude(?:_str|_bytes)?!\s*\(|\[path\s*=)\s*"(?<file>[^"]+)"
        | r\#\#"[\s\S]*?"\#\# | r\#"[\s\S]*?"\# | r"[^"]*"
        | "(?:\\[\s\S]|[^"\\])*" | '(?:\\.[^']*|[^'\\])'
        | \bmod\s+(?:r\#)?(?:(?<child>\w+)\s*;|(?<inline>\w+)\s*\{)
        | \buse\s+(?<tree>[^;]+);
        | \b(?<path>[a-z_]\w*(?:::\w+)+)
        | [{}]"###,
    )
});
static RUST_USE_PART: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"//[^\n]*|/\*[\s\S]*?\*/|\bas\s+\w+|\w+|[{},*]"));

/// What is written in a file about other files, before it is known which of them exist.
enum Source {
    Rust(RustSource),
    Python(Vec<PythonImport>),
    /// Paths in any other language.
    Paths(Vec<String>),
    Manifest {
        paths: Vec<String>,
        /// The name the package's library is imported under, and where its root file is.
        library: Option<(String, String)>,
        members: Option<Members>,
    },
}

struct RustSource {
    names: Names,
    references: BTreeSet<RustReference>,
}

/// `scope` is the innermost inline module around the reference.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum RustReference {
    File(String),
    Child { scope: NameId, name: String },
    Path { scope: NameId, names: NameId },
}

type NameId = usize;

/// The names of modules and paths in a file, as a tree. Each entry holds its parent and one name.
///
/// Paths share their prefixes, so the tree never outgrows the file, however deep the file nests.
struct Names(Vec<(NameId, String)>);

impl Names {
    /// The empty path.
    const ROOT: NameId = 0;

    fn path(&self, mut id: NameId) -> Vec<&str> {
        let mut path = Vec::new();
        while id != Self::ROOT {
            let (parent, name) = &self.0[id];
            path.push(name.as_str());
            id = *parent;
        }
        path.reverse();
        path
    }
}

/// How deep names can nest. Real code stays far below it, and it bounds the work a file can cause.
const MAX_NESTING: usize = 256;

struct NameTree<'t> {
    names: Names,
    depths: Vec<usize>,
    ids: HashMap<(NameId, &'t str), NameId>,
}

impl<'t> NameTree<'t> {
    fn new() -> Self {
        Self {
            names: Names(vec![(Names::ROOT, String::new())]),
            depths: vec![0],
            ids: HashMap::new(),
        }
    }

    /// The path `parent` with `name` after it. A path at the depth limit stays as it is.
    fn child(&mut self, parent: NameId, name: &'t str) -> NameId {
        let depth = self.depths[parent] + 1;
        if depth > MAX_NESTING {
            return parent;
        }
        *self.ids.entry((parent, name)).or_insert_with(|| {
            self.names.0.push((parent, name.to_owned()));
            self.depths.push(depth);
            self.depths.len() - 1
        })
    }
}

struct PythonImport {
    dots: usize,
    module: String,
    /// The name in `from module import name`.
    name: Option<String>,
}

/// The manifests that a workspace includes, matched relative to its own folder.
struct Members {
    included: Regex,
    excluded: Option<Regex>,
}

impl Source {
    fn parse(language: Language, text: &str) -> Self {
        // Every script pattern that starts with one of these is a comment or a string.
        let script_noise = ['/', '`', '"', '\''];
        match language {
            Language::Rust => Self::Rust(rust_references(text)),
            Language::Python => Self::Python(python_imports(text)),
            Language::Script => Self::Paths(paths(&SCRIPT_REFERENCE, &script_noise, text)),
            Language::Style => Self::Paths(paths(&STYLE_REFERENCE, &[], text)),
            Language::Html => Self::Paths(paths(&HTML_REFERENCE, &[], text)),
            Language::Markdown => Self::Paths(paths(&MARKDOWN_REFERENCE, &[], text)),
            Language::Manifest => Self::Manifest {
                paths: paths(&MANIFEST_REFERENCE, &[], text),
                library: library(text),
                members: workspace_members(text),
            },
        }
    }
}

/// Finds the tokens that do not start with one of `noise`, with their captures.
///
/// Captures cost several times more than finding a token, and most tokens are noise. A token cut
/// out of the text matches the same way, because no pattern looks past the end of its match.
fn tokens<'t>(
    pattern: &'static Regex,
    noise: &[char],
    text: &'t str,
) -> impl Iterator<Item = Captures<'t>> {
    pattern
        .find_iter(text)
        .filter(move |token| !token.as_str().starts_with(noise))
        .filter_map(|token| pattern.captures(token.as_str()))
}

/// Collects every path that `references` captures in `text`.
fn paths(references: &'static Regex, noise: &[char], text: &str) -> Vec<String> {
    tokens(references, noise, text)
        .filter_map(|captures| captures.iter().skip(1).flatten().next())
        .map(|reference| reference.as_str().to_owned())
        .collect()
}

fn workspace_members(text: &str) -> Option<Members> {
    let text = MANIFEST_COMMENT.replace_all(text, "");
    let matcher = |key: &str| {
        let list = MANIFEST_WORKSPACE
            .captures_iter(&text)
            .find(|list| &list[1] == key)?;
        let globs: Vec<_> = list[2]
            .split(',')
            .map(|glob| glob.trim().trim_matches(['"', '\'', '/']))
            .filter(|glob| !glob.is_empty())
            .map(|glob| regex::escape(glob).replace(r"\*", "[^/]*"))
            .collect();
        Regex::new(&format!("^(?:{})/Cargo.toml$", globs.join("|"))).ok()
    };
    Some(Members {
        included: matcher("members")?,
        excluded: matcher("exclude"),
    })
}

fn python_imports(text: &str) -> Vec<PythonImport> {
    let mut imports = Vec::new();
    let text = PYTHON_NOISE.replace_all(text, "");
    for import in PYTHON_IMPORT.captures_iter(&text) {
        if let Some(modules) = import.name("modules") {
            imports.extend(imported_names(modules.as_str()).map(|module| PythonImport {
                dots: 0,
                module: module.to_owned(),
                name: None,
            }));
            continue;
        }
        imports.extend(imported_names(&import["names"]).map(|name| PythonImport {
            dots: import["dots"].len(),
            module: import["module"].to_owned(),
            name: Some(name.to_owned()),
        }));
    }
    imports
}

fn rust_references(text: &str) -> RustSource {
    let mut tree = NameTree::new();
    let mut references = BTreeSet::new();
    let mut scope = Names::ROOT;
    // The module around each brace that is still open.
    let mut outer = Vec::new();
    for token in RUST_TOKEN.find_iter(text) {
        let token = token.as_str();
        match token {
            "{" => outer.push(scope),
            "}" => scope = outer.pop().unwrap_or(scope),
            _ => {}
        }
        if token.starts_with(['/', '"', '\'', '{', '}'])
            || token.starts_with("r#")
            || token.starts_with("r\"")
        {
            continue;
        }
        let Some(token) = RUST_TOKEN.captures(token) else {
            continue;
        };
        let part = |name| token.name(name).map(|part| part.as_str());
        if let Some(file) = part("file") {
            references.insert(RustReference::File(file.to_owned()));
        } else if let Some(child) = part("child") {
            references.insert(RustReference::Child {
                scope,
                name: child.to_owned(),
            });
        } else if let Some(inline) = part("inline") {
            outer.push(scope);
            scope = tree.child(scope, inline);
        } else if let Some(paths) = part("tree") {
            for names in use_paths(&mut tree, paths) {
                references.insert(RustReference::Path { scope, names });
            }
        } else if let Some(path) = part("path") {
            let names = path
                .split("::")
                .fold(Names::ROOT, |names, name| tree.child(names, name));
            references.insert(RustReference::Path { scope, names });
        }
    }
    RustSource {
        names: tree.names,
        references,
    }
}

fn links(
    files: &[PathBuf],
    sources: &Sources,
    include: impl Fn(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    let mut project = Project {
        files,
        places: (files.iter().map(PathBuf::as_path)).zip(0..).collect(),
        crates: BTreeMap::new(),
    };
    let sources: Vec<_> = files
        .iter()
        .enumerate()
        .filter_map(|(file, path)| Some((file, &sources.get(path)?.1)))
        .collect();
    for &(file, source) in &sources {
        if let Source::Manifest { library, .. } = source
            && let Some((name, library)) = library
            && let Some(library) = project.find(&folder_of(&files[file]).join(library), &[""])
        {
            project.crates.insert(name.clone(), library);
        }
    }

    let mut links = BTreeSet::new();
    for (file, source) in sources {
        for target in project.targets(file, source) {
            if file != target && include(file, target) {
                links.insert((file, target));
            }
        }
    }
    links.into_iter().collect()
}

/// Reads the name a package's library is imported under, and where its root file is.
fn library(manifest: &str) -> Option<(String, String)> {
    let mut section = "";
    let mut name = None;
    let mut path = "src/lib.rs";
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
        } else if let Some((key, value)) = line.split_once('=')
            && let Some(value) = value.split('"').nth(1)
        {
            match (section, key.trim()) {
                ("[package]", "name") => name = name.or(Some(value)),
                ("[lib]", "name") => name = Some(value),
                ("[lib]", "path") => path = value,
                _ => {}
            }
        }
    }
    Some((name?.replace('-', "_"), path.to_owned()))
}

fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

/// Follows `reference` from `folder`. Gives nothing when it leads out of the project.
fn follow(folder: &Path, reference: &str) -> Option<PathBuf> {
    let mut path = folder.to_path_buf();
    for part in Path::new(reference).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::ParentDir if !path.pop() => return None,
            _ => {}
        }
    }
    Some(path)
}

struct Project<'a> {
    files: &'a [PathBuf],
    /// Where each path is in `files`.
    places: HashMap<&'a Path, usize>,
    /// The root file of each local Rust library, by the name code imports it under.
    crates: BTreeMap<String, usize>,
}

impl Project<'_> {
    /// Returns the files that `file` references. It may repeat files and include `file` itself.
    fn targets(&self, file: usize, source: &Source) -> Vec<usize> {
        match source {
            Source::Rust(references) => self.rust_targets(file, references),
            Source::Python(imports) => self.python_targets(file, imports),
            Source::Paths(paths) => self.path_targets(file, paths),
            Source::Manifest { paths, members, .. } => {
                let mut targets = self.path_targets(file, paths);
                targets.extend(members.iter().flat_map(|list| self.members(file, list)));
                targets
            }
        }
    }

    /// Finds the first listed file that `path` plus one of `suffixes` names.
    fn find(&self, path: &Path, suffixes: &[&str]) -> Option<usize> {
        suffixes.iter().find_map(|suffix| {
            let candidate = match suffix.strip_prefix('/') {
                Some(child) => path.join(child),
                None => {
                    let mut name = path.as_os_str().to_owned();
                    name.push(suffix);
                    name.into()
                }
            };
            self.places.get(candidate.as_path()).copied()
        })
    }

    /// Resolves the paths written in `file`.
    fn path_targets(&self, file: usize, paths: &[String]) -> Vec<usize> {
        let Some(language) = Language::of(&self.files[file]) else {
            return Vec::new();
        };
        let folder = folder_of(&self.files[file]);
        let resolve = |reference: &String| {
            let reference = reference.split(['?', '#']).next()?;
            let path = follow(folder, reference)?;
            let found = self.find(&path, language.suffixes());
            match language {
                // TypeScript sources import each other under the name of the compiled file.
                Language::Script if reference.ends_with("js") || reference.ends_with("jsx") => {
                    found.or_else(|| self.find(&path.with_extension(""), language.suffixes()))
                }
                // Documents also name files by their path from the project folder.
                Language::Html | Language::Markdown => found
                    .or_else(|| self.find(&follow(Path::new(""), reference)?, language.suffixes())),
                _ => found,
            }
        };
        paths.iter().filter_map(resolve).collect()
    }

    fn members(&self, file: usize, list: &Members) -> Vec<usize> {
        let folder = folder_of(&self.files[file]);
        let is_member = |path: &PathBuf| {
            path.strip_prefix(folder).is_ok_and(|path| {
                let path = path.to_string_lossy();
                list.included.is_match(&path)
                    && !list
                        .excluded
                        .as_ref()
                        .is_some_and(|list| list.is_match(&path))
            })
        };
        (0..self.files.len())
            .filter(|&index| is_member(&self.files[index]))
            .collect()
    }

    fn python_targets(&self, file: usize, imports: &[PythonImport]) -> Vec<usize> {
        let folder = folder_of(&self.files[file]);
        // Absolute imports start where Python would: a folder that is not itself a package.
        let mut roots: Vec<_> = folder
            .ancestors()
            .filter(|folder| self.find(folder, &["/__init__.py"]).is_none())
            .collect();
        roots.push(Path::new("src"));
        let absolute = |module: &str| {
            let module = module.replace('.', "/");
            roots
                .iter()
                .find_map(|root| self.find(&root.join(&module), Language::Python.suffixes()))
        };
        let relative = |dots: usize, module: &str| {
            let package = folder.ancestors().nth(dots - 1)?;
            let module = package.join(module.replace('.', "/"));
            self.find(&module, Language::Python.suffixes())
        };
        let target = |import: &PythonImport| {
            let resolve = |module: &str| match import.dots {
                0 => absolute(module),
                dots => relative(dots, module),
            };
            let module = import.module.as_str();
            // An imported name is either a module of its own or something the named module defines.
            let submodule = match (module, &import.name) {
                (_, None) => return resolve(module),
                ("", Some(name)) => name.clone(),
                (_, Some(name)) => format!("{module}.{name}"),
            };
            resolve(&submodule).or_else(|| resolve(module))
        };
        imports.iter().filter_map(target).collect()
    }

    fn rust_targets(&self, file: usize, source: &RustSource) -> Vec<usize> {
        let path = &self.files[file];
        let folder = folder_of(path);
        let is_crate_root = self.is_crate_root(file);
        let own = if is_crate_root || path.ends_with("mod.rs") {
            folder.to_path_buf()
        } else {
            path.with_extension("")
        };
        let crate_root = if is_crate_root {
            Some(file)
        } else {
            folder.ancestors().find_map(|folder| {
                let mut libraries = self.crates.values().copied();
                libraries
                    .find(|&library| folder_of(&self.files[library]) == folder)
                    .or_else(|| self.find(folder, &["/lib.rs", "/main.rs"]))
            })
        };
        let module = |scope: NameId| {
            let mut module = own.clone();
            module.extend(source.names.path(scope));
            module
        };
        let target = |reference: &RustReference| match reference {
            RustReference::File(path) => self.find(&follow(folder, path)?, &[""]),
            RustReference::Child { scope, name } => {
                self.find(&module(*scope).join(name), Language::Rust.suffixes())
            }
            RustReference::Path { scope, names } => {
                let scope = RustScope {
                    file,
                    own: &own,
                    module: module(*scope),
                    crate_root,
                };
                self.rust_file(scope, &source.names.path(*names))
            }
        };
        source.references.iter().filter_map(target).collect()
    }

    /// Whether Cargo compiles `file` as a crate of its own, so its modules are its siblings.
    fn is_crate_root(&self, file: usize) -> bool {
        let path = &self.files[file];
        let folder = folder_of(path);
        let is_target_folder = ["benches", "examples", "tests"]
            .iter()
            .any(|name| folder.ends_with(name));
        path.ends_with("lib.rs")
            || path.ends_with("main.rs")
            || folder.ends_with("src/bin")
            || (is_target_folder && self.find(folder_of(folder), &["/Cargo.toml"]).is_some())
            || self.crates.values().any(|&library| library == file)
    }

    /// Finds the file that holds the innermost module on a Rust path.
    fn rust_file(&self, scope: RustScope, path: &[&str]) -> Option<usize> {
        let suffixes = Language::Rust.suffixes();
        let mut module = scope.module;
        let mut names = path;
        while let [name, rest @ ..] = names {
            match *name {
                "crate" => module = folder_of(&self.files[scope.crate_root?]).to_path_buf(),
                "super" => _ = module.pop(),
                "self" => {}
                _ => break,
            }
            names = rest;
        }
        let is_bare = names.len() == path.len();
        let mut file = if module == scope.own {
            Some(scope.file)
        } else {
            scope
                .crate_root
                .filter(|&root| folder_of(&self.files[root]) == module)
                .or_else(|| self.find(&module, suffixes))
        };
        if is_bare {
            let (name, rest) = names.split_first()?;
            if self.find(&module.join(name), suffixes).is_none() {
                let library = *self.crates.get(*name)?;
                module = folder_of(&self.files[library]).to_path_buf();
                file = Some(library);
                names = rest;
            }
        }
        for name in names {
            module.push(name);
            let Some(inner) = self.find(&module, suffixes) else {
                break;
            };
            file = Some(inner);
        }
        file
    }
}

/// Where a Rust path is written. A module is named by the folder that holds its child modules.
struct RustScope<'a> {
    file: usize,
    /// The module that `file` defines.
    own: &'a Path,
    /// `own`, or an inline module inside it.
    module: PathBuf,
    crate_root: Option<usize>,
}

/// Flattens `a::{b, c::{self, D}}` into `a::b`, `a::c::self` and `a::c::D`.
fn use_paths<'t>(names: &mut NameTree<'t>, tree: &'t str) -> Vec<NameId> {
    let mut paths = Vec::new();
    let mut path = Names::ROOT;
    let mut prefixes = Vec::new();
    // Set while `path` ends in a name that is not a prefix of something already flattened.
    let mut is_leaf = false;
    for part in RUST_USE_PART.find_iter(tree) {
        match part.as_str() {
            "{" => {
                prefixes.push(path);
                is_leaf = false;
            }
            end @ ("," | "}") => {
                if is_leaf {
                    paths.push(path);
                }
                path = prefixes.last().copied().unwrap_or(Names::ROOT);
                if end == "}" {
                    prefixes.pop();
                }
                is_leaf = false;
            }
            "*" => is_leaf = true,
            name if name.starts_with('/') || name.contains(char::is_whitespace) => {}
            name => {
                path = names.child(path, name);
                is_leaf = true;
            }
        }
    }
    if is_leaf {
        paths.push(path);
    }
    paths
}

/// Splits `(a, b as c)` into `a` and `b`.
fn imported_names(list: &str) -> impl Iterator<Item = &str> {
    list.trim_matches(['(', ')'])
        .split(',')
        .filter_map(|name| name.split_whitespace().next())
}

#[cfg(test)]
mod tests {
    use super::{
        Index, Listing, MAX_FILES, MAX_SOURCE_BYTES, Snapshot, Source, map_path_allowed, scan,
    };
    use std::{
        env,
        fs::{self, File, FileTimes, Permissions},
        os::unix::fs::{PermissionsExt as _, symlink},
        path::{Path, PathBuf},
        process, thread,
        time::{Duration, SystemTime},
    };

    /// A project folder that is deleted when the test ends.
    struct Project(PathBuf);

    impl Project {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let root = env::temp_dir().join(format!("globe-index-{}-{name}", process::id()));
            fs::create_dir_all(&root).unwrap();
            let project = Self(root);
            for (path, text) in files {
                let path = project.0.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            project
        }

        fn scan(&self) -> Snapshot {
            scan(&self.0).unwrap()
        }

        fn rescan(&self, index: &mut Index) -> Snapshot {
            index.scan(&Listing::of(&self.0).unwrap())
        }

        fn turn(&self, paths: &[&str]) -> Snapshot {
            let changed = paths.iter().map(PathBuf::from).collect();
            Index::new(self.0.clone()).scan_changes(&Listing::of(&self.0).unwrap(), &changed)
        }

        /// The links as `from -> to`, in order.
        fn links(&self) -> Vec<String> {
            let Snapshot { files, links, .. } = self.scan();
            let name = |index: usize| files[index].display();
            links
                .iter()
                .map(|&(from, to)| format!("{} -> {}", name(from), name(to)))
                .collect()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn deeply_nested_code_stays_within_the_size_of_its_file() {
        // Each reference used to keep its own copy of every module around it.
        let modules = format!("{}{}", "mod a{b::c;".repeat(9000), "b::d;".repeat(5000));
        let braces = format!("use {}x{};", "a::{b,".repeat(9000), "}".repeat(9000));
        for text in [modules, braces] {
            let source = super::rust_references(&text);
            assert!(source.names.0.len() <= text.len() / 2);
            let deepest = (0..source.names.0.len()).map(|id| source.names.path(id).len());
            assert_eq!(deepest.max(), Some(super::MAX_NESTING));
        }
    }

    #[test]
    fn lists_only_files_worth_showing() {
        let project = Project::new(
            "list",
            &[
                (".gitignore", "*.log\n!.env\n"),
                (".env", "TOKEN=1"),
                (".github/ci.yml", ""),
                ("a/z.rs", ""),
                ("a-b.rs", ""),
                ("debug.log", ""),
                ("Cargo.lock", ""),
                ("app.min.js", ""),
                ("logo.PNG", ""),
                ("server.pem", ""),
                ("secrets.yaml", ""),
                ("secrets.rs", ""),
                ("node_modules/x/index.js", ""),
                ("notes", ""),
            ],
        );
        symlink(project.0.join("notes"), project.0.join("alias")).unwrap();
        symlink(project.0.join("a"), project.0.join("folder-alias")).unwrap();

        let snapshot = project.scan();
        let expected = ["a/z.rs", "a-b.rs", "notes", "secrets.rs"].map(PathBuf::from);
        assert_eq!(snapshot.files, expected);
        assert!(!snapshot.limited);
        assert_eq!(snapshot, project.scan());
    }

    #[test]
    fn a_saved_turn_finds_deep_files_and_both_directions_before_sampling() {
        let names: Vec<_> = (0..MAX_FILES).map(|i| format!("src/{i}.ts")).collect();
        let mut files: Vec<_> = names.iter().map(|name| (name.as_str(), "")).collect();
        files.extend([
            ("src/late/deep/edit.ts", "import './used'"),
            ("src/late/deep/used.ts", "import './further'"),
            ("src/late/deep/further.ts", ""),
            ("src/late/deep/notes.txt", ""),
            (
                "src/late/user.ts",
                "import './deep/edit'; import './deep/used'",
            ),
        ]);
        let project = Project::new("turn-deep", &files);
        let ordinary = project.scan();
        assert!(
            ordinary
                .files
                .iter()
                .all(|path| !path.starts_with("src/late"))
        );
        let turn = project.turn(&[
            "src/late/deep/notes.txt",
            "src/late/deep/edit.ts",
            "src/late/deep/edit.ts",
            "src/gone.ts",
        ]);
        assert_eq!(
            turn.files,
            [
                "src/late/deep/edit.ts",
                "src/late/deep/notes.txt",
                "src/late/deep/used.ts",
                "src/late/user.ts",
            ]
            .map(PathBuf::from)
        );
        assert_eq!(turn.changed, Some([0, 1].into()));
        assert_eq!(turn.links, [(0, 2), (3, 0)]);
        assert_eq!(turn.total, 5, "the missing file is counted once");
        assert!(!turn.limited);
        assert_eq!(project.scan(), ordinary);
    }

    #[test]
    fn a_saved_turn_reserves_space_for_changes_and_counts_excess_neighbors() {
        let names: Vec<_> = (0..MAX_FILES).map(|i| format!("a{i}.ts")).collect();
        let mut files: Vec<_> = names
            .iter()
            .map(|name| (name.as_str(), "import './z'"))
            .collect();
        files.push(("z.ts", ""));
        let project = Project::new("turn-full", &files);
        let turn = project.turn(&["z.ts"]);
        assert_eq!(turn.files.len(), MAX_FILES);
        assert_eq!(turn.total, MAX_FILES + 1);
        assert_eq!(turn.files.last().unwrap(), Path::new("z.ts"));
        assert_eq!(turn.changed, Some([MAX_FILES - 1].into()));
        assert_eq!(turn.links.len(), MAX_FILES - 1);
        assert!(
            turn.links
                .iter()
                .all(|&(from, to)| from < to && to == MAX_FILES - 1)
        );
        assert!(turn.files.is_sorted());

        let all: Vec<_> = files.iter().map(|&(name, _)| name).collect();
        let full = project.turn(&all);
        assert_eq!(full.files.len(), MAX_FILES);
        assert_eq!(full.changed.unwrap().len(), MAX_FILES);
        assert_eq!(full.total, MAX_FILES + 1);
        assert!(
            full.links.is_empty(),
            "the omitted file has no dangling links"
        );
    }

    #[test]
    fn a_saved_turn_skips_ineligible_paths_and_marks_an_incomplete_scan() {
        for path in [
            "",
            "/other.rs",
            "../other.rs",
            "src/../other.rs",
            "src/new\nline.ts",
            ".env.local",
            "app/.hidden/token.ts",
            "vendor/a.rs",
            "credentials.json",
            "cert.pem",
            "x.min.js",
            "logo.PNG",
        ] {
            assert!(!map_path_allowed(Path::new(path)), "{path}");
        }
        assert!(map_path_allowed(Path::new("src/secrets.rs")));
        let text = format!(
            "import './alias'; import './ok';{}import './late'",
            " ".repeat(MAX_SOURCE_BYTES as usize)
        );
        let project = Project::new(
            "turn-filter",
            &[
                ("edit.ts", &text),
                ("ok.ts", ""),
                ("late.ts", ""),
                ("credentials.json", ""),
            ],
        );
        symlink("late.ts", project.0.join("alias.ts")).unwrap();
        let turn = project.turn(&["edit.ts", "credentials.json", "alias.ts"]);
        assert_eq!(turn.files, ["edit.ts", "ok.ts"].map(PathBuf::from));
        assert_eq!(turn.links, [(0, 1)]);
        assert_eq!(turn.total, 4);
        assert!(turn.limited);
        let deleted = project.turn(&["gone.ts"]);
        assert!(deleted.files.is_empty());
        assert_eq!(deleted.total, 1);
        assert_eq!(deleted.changed, Some(Default::default()));
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        assert!(scan(Path::new("/nonexistent/globe")).is_err());
    }

    #[test]
    fn a_large_project_keeps_code_before_data() {
        let names: Vec<_> = (0..MAX_FILES).map(|n| format!("data/{n}.txt")).collect();
        let mut files: Vec<_> = names.iter().map(|name| (name.as_str(), "")).collect();
        files.extend([("z/deep/a.js", "import './b.js'"), ("z/deep/b.js", "")]);
        let project = Project::new("large", &files);

        let snapshot = project.scan();
        assert_eq!(snapshot.files.len(), MAX_FILES);
        assert_eq!(snapshot.total, MAX_FILES + 2);
        assert_eq!(project.links(), ["z/deep/a.js -> z/deep/b.js"]);
    }

    #[test]
    fn every_folder_of_a_large_project_is_on_the_map() {
        let names: Vec<_> = ["apps", "web", "zebra"]
            .iter()
            .flat_map(|top| (0..MAX_FILES).map(move |n| format!("{top}/src/{n}.ts")))
            .collect();
        let files: Vec<_> = names.iter().map(|name| (name.as_str(), "")).collect();
        let snapshot = Project::new("fair", &files).scan();
        assert_eq!(snapshot.files.len(), MAX_FILES);
        for top in ["apps", "web", "zebra"] {
            let shown = snapshot.files.iter().filter(|path| path.starts_with(top));
            assert!(shown.count() >= MAX_FILES / 3, "{top}");
        }
    }

    #[test]
    fn follows_rust_modules_and_paths() {
        let project = Project::new(
            "rust",
            &[
                ("Cargo.toml", "[package]\nname = \"my-app\"\n"),
                (
                    "src/lib.rs",
                    "mod a; pub mod b; mod shared;\n#[path = \"odd/name.rs\"] mod odd;",
                ),
                ("src/main.rs", "fn main() { my_app::run() }"),
                (
                    "src/a.rs",
                    "mod inner;\nuse crate::{b::{self, Thing as T}, /* shared, */ Root};\n\
                     #[cfg(test)] mod tests { use super::*; use super::super::shared::X; }",
                ),
                (
                    "src/a/inner.rs",
                    "use super::A;\nconst PAGE: &str = include_str!(\"../page.html\");",
                ),
                ("src/b/mod.rs", "fn f() { crate::shared::g::<u8>('\"') }"),
                (
                    "src/shared.rs",
                    "// use crate::a::A;\nconst A: &str = \"use crate::a::A;\";\n\
                     const B: &str = r#\"mod \"b\"; use crate::b;\"#;\nuse std::fs;",
                ),
                ("src/odd/name.rs", "use *; use {}; } mod"),
                ("src/page.html", ""),
                ("tests/flow.rs", "mod common;\nuse my_app::a::inner::Z;"),
                ("tests/common/mod.rs", ""),
            ],
        );
        assert_eq!(
            project.links(),
            [
                "src/a/inner.rs -> src/a.rs",
                "src/a/inner.rs -> src/page.html",
                "src/a.rs -> src/a/inner.rs",
                "src/a.rs -> src/b/mod.rs",
                "src/a.rs -> src/lib.rs",
                "src/a.rs -> src/shared.rs",
                "src/b/mod.rs -> src/shared.rs",
                "src/lib.rs -> src/a.rs",
                "src/lib.rs -> src/b/mod.rs",
                "src/lib.rs -> src/odd/name.rs",
                "src/lib.rs -> src/shared.rs",
                "src/main.rs -> src/lib.rs",
                "tests/flow.rs -> src/a/inner.rs",
                "tests/flow.rs -> tests/common/mod.rs",
            ]
        );
    }

    #[test]
    fn follows_a_library_with_a_custom_name_and_path() {
        let project = Project::new(
            "library",
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"rust-ui\"\n[lib]\nname = \"ui\"\npath = \"src/ui.rs\"\n",
                ),
                ("src/ui.rs", "mod view;"),
                ("src/view.rs", "use crate::App;"),
                ("examples/hello.rs", "use ui::view::View;"),
            ],
        );
        assert_eq!(
            project.links(),
            [
                "Cargo.toml -> src/ui.rs",
                "examples/hello.rs -> src/view.rs",
                "src/ui.rs -> src/view.rs",
                "src/view.rs -> src/ui.rs",
            ]
        );
    }

    #[test]
    fn follows_relative_script_imports() {
        let project = Project::new(
            "script",
            &[
                (
                    "src/app.tsx",
                    "import React from 'react';\nimport {\n  Button,\n} from './ui';\n\
                     export * from \"./util.js\";\nimport './app.css?inline';\n\
                     // import './old';\nconst text = `import './old'`;\n\
                     const page = () => import('./page');\nimport '../../outside';",
                ),
                ("src/old.ts", ""),
                (
                    "src/page.vue",
                    "<script>const x = require('./util')</script>",
                ),
                ("src/ui/index.ts", "import { app } from '../app';"),
                ("src/util.ts", ""),
                (
                    "src/app.css",
                    "@import url('./base.css');\n/* @import 'old.css'; */",
                ),
                ("src/base.css", ""),
                ("src/old.css", ""),
            ],
        );
        assert_eq!(
            project.links(),
            [
                "src/app.css -> src/base.css",
                "src/app.tsx -> src/app.css",
                "src/app.tsx -> src/page.vue",
                "src/app.tsx -> src/ui/index.ts",
                "src/app.tsx -> src/util.ts",
                "src/page.vue -> src/util.ts",
                "src/ui/index.ts -> src/app.tsx",
            ]
        );
    }

    #[test]
    fn follows_python_imports() {
        let project = Project::new(
            "python",
            &[
                ("src/app/__init__.py", ""),
                (
                    "src/app/main.py",
                    "\"\"\"Example:\nfrom .old import x\n\"\"\"\nimport json, logging\n\
                     from . import (\n    models,  # the (data)\n    views as v,\n)\n\
                     from .db.engine import connect\n# from .old import x\n",
                ),
                ("src/app/logging.py", ""),
                ("src/app/models.py", "from . import VERSION"),
                ("src/app/old.py", ""),
                ("src/app/views.py", "from app.db import engine"),
                ("src/app/db/__init__.py", ""),
                ("src/app/db/engine.py", "from ..models import Base"),
                (
                    "tests/test_app.py",
                    "import app.views\nfrom app import models",
                ),
            ],
        );
        assert_eq!(
            project.links(),
            [
                "src/app/db/engine.py -> src/app/models.py",
                "src/app/main.py -> src/app/db/engine.py",
                "src/app/main.py -> src/app/models.py",
                "src/app/main.py -> src/app/views.py",
                "src/app/models.py -> src/app/__init__.py",
                "src/app/views.py -> src/app/db/engine.py",
                "tests/test_app.py -> src/app/models.py",
                "tests/test_app.py -> src/app/views.py",
            ]
        );
    }

    #[test]
    fn follows_documents_and_manifests() {
        let project = Project::new(
            "documents",
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nmembers = [\"crates/*\", # \"tools/old\",\n]\n\
                     exclude = [\"crates/skip\"]\n",
                ),
                (
                    "crates/one/Cargo.toml",
                    "[package]\nname = \"one\"\n[dependencies]\ntwo = { path = \"../two\" }\n",
                ),
                ("crates/skip/Cargo.toml", ""),
                ("crates/two/Cargo.toml", ""),
                ("tools/old/Cargo.toml", ""),
                (
                    "README.md",
                    "[guide](docs/guide.md#start) [site](https://example.com/run.sh)\n\
                     ```\n[old](docs/old.md)\n```\n",
                ),
                (
                    "docs/guide.md",
                    "Run `scripts/run.sh --fast`, see [home].\n\n[home]: ../README.md\n",
                ),
                ("docs/old.md", ""),
                ("scripts/run.sh", ""),
                (
                    "web/index.html",
                    "<!-- <script src=\"old.js\"></script> -->\n\
                     <link href='style.css'><script src=\"/src/main.js\"></script>",
                ),
                ("web/old.js", ""),
                ("web/src/main.js", ""),
                ("web/style.css", ""),
            ],
        );
        assert_eq!(
            project.links(),
            [
                "Cargo.toml -> crates/one/Cargo.toml",
                "Cargo.toml -> crates/two/Cargo.toml",
                "README.md -> docs/guide.md",
                "crates/one/Cargo.toml -> crates/two/Cargo.toml",
                "docs/guide.md -> README.md",
                "docs/guide.md -> scripts/run.sh",
                "web/index.html -> web/src/main.js",
                "web/index.html -> web/style.css",
            ]
        );
    }

    /// Runs every step on one index and checks each result against a scan that remembers nothing.
    fn rescan_matches_a_fresh_scan(name: &str, pause: Duration) {
        let project = Project::new(
            name,
            &[
                ("Cargo.toml", "[package]\nname = \"app\"\n"),
                ("src/lib.rs", "mod a; mod b;"),
                ("src/a.rs", "use crate::b::B;"),
                ("src/b.rs", ""),
                ("tests/flow.rs", "use app::a::A;"),
                ("web/main.ts", "import './one'"),
                ("web/one.ts", ""),
                ("web/two.ts", ""),
                ("pkg/__init__.py", ""),
                ("pkg/x.py", "from . import y"),
                ("pkg/y.py", ""),
                ("README.md", "[a](src/a.rs)"),
            ],
        );
        let root = &project.0;
        let write = |path: &str, text: &str| {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), text).unwrap();
        };
        let remove = |path: &str| fs::remove_file(root.join(path)).unwrap();
        let rename = |from: &str, to: &str| fs::rename(root.join(from), root.join(to)).unwrap();
        let mode = |path: &str, mode: u32| {
            fs::set_permissions(root.join(path), Permissions::from_mode(mode)).unwrap();
        };
        let steps: &[(&str, &dyn Fn())] = &[
            ("no change", &|| {}),
            ("edit", &|| write("src/b.rs", "use crate::a::A;")),
            ("edit of the same size", &|| {
                write("web/main.ts", "import './two'");
            }),
            ("edit that restores the size and time", &|| {
                let path = root.join("web/main.ts");
                let time = fs::metadata(&path).unwrap().modified().unwrap();
                fs::write(&path, "import './one'").unwrap();
                let times = FileTimes::new().set_modified(time);
                File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_times(times)
                    .unwrap();
            }),
            ("replacement by a renamed file", &|| {
                write("web/main.ts.tmp", "import './two'");
                rename("web/main.ts.tmp", "web/main.ts");
            }),
            ("add a file that an old one names", &|| {
                write("src/c.rs", "use crate::a::A;");
                write("src/lib.rs", "mod a; mod b; mod c; mod d;");
            }),
            ("add only the target", &|| write("src/d.rs", "")),
            ("delete a target", &|| remove("src/a.rs")),
            ("put it back as a folder module", &|| {
                write("src/a/mod.rs", "use super::b::B;");
            }),
            ("rename a file", &|| rename("web/two.ts", "web/three.ts")),
            ("rename a folder", &|| rename("web", "site")),
            ("swap two files", &|| {
                rename("pkg/x.py", "pkg/z.py");
                rename("pkg/y.py", "pkg/x.py");
                rename("pkg/z.py", "pkg/y.py");
            }),
            ("a folder stops being a package", &|| {
                remove("pkg/__init__.py");
                write("pkg/x.py", "import y");
            }),
            ("rename the crate", &|| {
                write("Cargo.toml", "[package]\nname = \"tool\"\n");
            }),
            ("follow the new name", &|| {
                write("tests/flow.rs", "use tool::a::A;");
            }),
            ("move the library", &|| {
                write(
                    "Cargo.toml",
                    "[package]\nname = \"tool\"\n[lib]\npath = \"src/b.rs\"\n",
                );
            }),
            ("become a workspace", &|| {
                write("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
            }),
            ("add a member", &|| {
                write("crates/one/Cargo.toml", "[package]\nname = \"one\"\n");
                write("crates/one/src/lib.rs", "");
            }),
            ("delete the manifest", &|| remove("Cargo.toml")),
            ("ignore a folder", &|| write(".gitignore", "src/a/\n")),
            ("ignore something else", &|| write(".gitignore", "*.py\n")),
            ("bring one back", &|| write("pkg/.ignore", "!x.py\n")),
            ("exclude a file", &|| {
                write(".git/info/exclude", "README.md\n");
            }),
            ("ignore nothing", &|| {
                remove(".gitignore");
                remove("pkg/.ignore");
                remove(".git/info/exclude");
            }),
            ("lose access", &|| mode("src/lib.rs", 0o000)),
            ("get access back", &|| mode("src/lib.rs", 0o644)),
            ("a file becomes a folder", &|| {
                remove("src/d.rs");
                write("src/d.rs/inner.rs", "");
            }),
            ("a link takes a file's place", &|| {
                remove("src/c.rs");
                symlink(root.join("src/b.rs"), root.join("src/c.rs")).unwrap();
            }),
            ("more files than are listed", &|| {
                for n in 0..MAX_FILES {
                    write(&format!("a{n}.rs"), "");
                }
            }),
            ("back under the limit", &|| {
                for n in 0..MAX_FILES {
                    remove(&format!("a{n}.rs"));
                }
            }),
        ];

        let mut index = Index::new(root.clone());
        project.rescan(&mut index);
        let mut results = Vec::new();
        for (step, change) in steps {
            thread::sleep(pause);
            change();
            let snapshot = project.rescan(&mut index);
            assert_eq!(snapshot, project.scan(), "{step}");
            results.push(snapshot);
        }
        // Most steps must change the result, or they would prove nothing.
        results.dedup();
        assert!(results.len() > 20, "{}", results.len());
    }

    #[test]
    fn a_rescan_matches_a_fresh_scan_after_every_change() {
        rescan_matches_a_fresh_scan("settled", Duration::from_millis(30));
    }

    #[test]
    fn a_rescan_matches_a_fresh_scan_during_quick_changes() {
        rescan_matches_a_fresh_scan("quick", Duration::ZERO);
    }

    #[test]
    fn a_rescan_reads_only_settled_files_that_changed() {
        let project = Project::new(
            "reuse",
            &[
                ("a.js", "import './b.js'"),
                ("b.js", "import './a.js'"),
                ("c.js", ""),
            ],
        );
        thread::sleep(Duration::from_millis(30));
        let mut index = Index::new(project.0.clone());
        project.rescan(&mut index);
        // Forget what the files say without telling the index that they changed.
        for (_, source) in index.sources.values_mut() {
            *source = Source::Paths(Vec::new());
        }
        assert_eq!(project.rescan(&mut index).links, []);
        let before = SystemTime::now();
        fs::write(project.0.join("b.js"), "import './c.js'").unwrap();
        assert_eq!(project.rescan(&mut index).links, [(1, 2)]);
        // The clock may not have ticked since that write, so nothing is assumed about it
        // yet. A busy machine can take longer than that.
        if before.elapsed().unwrap() < Duration::from_millis(20) {
            assert!(index.sources[Path::new("b.js")].0.is_none());
        }
        fs::remove_file(project.0.join("c.js")).unwrap();
        project.rescan(&mut index);
        assert_eq!(index.sources.len(), 2);
    }
}
