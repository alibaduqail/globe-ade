//! Reads a project folder into the files worth showing and the references between them.
//!
//! References are matched as text, so this follows ordinary code and not every construct a compiler
//! accepts. A reference only becomes a link when it resolves to a listed file.

use ignore::WalkBuilder;
use regex::{Captures, Regex};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read as _},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

/// The most files a snapshot lists.
const MAX_FILES: usize = 320;
/// The most files and folders a scan looks at before it stops.
const MAX_VISITED: usize = 20_000;
/// How much of each file is searched for references.
const MAX_SOURCE_BYTES: u64 = 128 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    /// Paths relative to the scanned folder, sorted.
    pub files: Vec<PathBuf>,
    /// Indices into `files`, from the file that holds the reference to the file it names.
    pub links: Vec<(usize, usize)>,
    /// Whether the folder has more files than are listed.
    pub limited: bool,
}

/// Lists the files under `root` and links the ones that reference each other.
///
/// Files that cannot be read are listed without links. Only an unreadable `root` is an error.
pub(crate) fn scan(root: &Path) -> io::Result<Snapshot> {
    fs::read_dir(root)?;
    let (files, limited) = list(root);
    let links = links(root, &files);
    Ok(Snapshot {
        files,
        links,
        limited,
    })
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
    "env", "jks", "kdbx", "key", "keystore", "p12", "pem", "pfx", "tfstate", "tfvars",
];
/// Names that hold secrets unless the file is source code.
#[rustfmt::skip]
const SECRET_STEMS: &[&str] = &[
    "credentials", "id_dsa", "id_ecdsa", "id_ed25519", "id_rsa", "secret", "secrets",
    "service-account",
];

/// Returns the sorted files to show, and whether any were left out.
fn list(root: &Path) -> (Vec<PathBuf>, bool) {
    let walk = WalkBuilder::new(root)
        .require_git(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            // An ignore file can re-include a hidden file, such as with `!.env`.
            entry.depth() == 0 || !(name.starts_with('.') || NOISY_FOLDERS.contains(&&*name))
        })
        .build();
    let mut files = Vec::new();
    let mut limited = false;
    for (visited, entry) in walk.enumerate() {
        if visited == MAX_VISITED {
            limited = true;
            break;
        }
        if let Ok(entry) = entry
            && entry.file_type().is_some_and(|kind| kind.is_file())
            && let Ok(path) = entry.path().strip_prefix(root)
            && is_listed(path)
        {
            files.push(path.to_path_buf());
        }
    }
    if files.len() > MAX_FILES {
        limited = true;
        // Code comes before data, and files near the root come before deep ones.
        files.sort_by_cached_key(|path| {
            let is_data = Language::of(path).is_none();
            (is_data, path.components().count(), path.clone())
        });
        files.truncate(MAX_FILES);
    }
    files.sort();
    (files, limited)
}

fn is_listed(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
    let is_secret = SECRET_EXTENSIONS.contains(&extension)
        || (SECRET_STEMS.contains(&stem) && Language::of(path).is_none());
    let is_generated = GENERATED_SUFFIXES
        .iter()
        .any(|suffix| name.ends_with(suffix));
    !is_secret && !is_generated && !BINARY_EXTENSIONS.contains(&extension)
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

fn links(root: &Path, files: &[PathBuf]) -> Vec<(usize, usize)> {
    let mut project = Project {
        files,
        crates: BTreeMap::new(),
    };
    for path in files.iter().filter(|path| path.ends_with("Cargo.toml")) {
        if let Some(text) = read_source(&root.join(path))
            && let Some((name, library)) = library(&text)
            && let Some(library) = project.find(&folder_of(path).join(library), &[""])
        {
            project.crates.insert(name, library);
        }
    }

    let mut links = BTreeSet::new();
    for (file, path) in files.iter().enumerate() {
        if let Some(language) = Language::of(path)
            && let Some(text) = read_source(&root.join(path))
        {
            let targets = project.targets(file, language, &text);
            links.extend(targets.into_iter().map(|target| (file, target)));
        }
    }
    links.retain(|(from, to)| from != to);
    links.into_iter().collect()
}

fn read_source(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    let file = File::open(path).ok()?;
    file.take(MAX_SOURCE_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads the name a package's library is imported under, and where its root file is.
fn library(manifest: &str) -> Option<(String, &str)> {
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
    Some((name?.replace('-', "_"), path))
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
    /// The root file of each local Rust library, by the name code imports it under.
    crates: BTreeMap<String, usize>,
}

impl Project<'_> {
    /// Returns the files that `file` references. It may repeat files and include `file` itself.
    fn targets(&self, file: usize, language: Language, text: &str) -> Vec<usize> {
        match language {
            Language::Rust => self.rust_targets(file, text),
            Language::Python => self.python_targets(file, text),
            Language::Script => self.path_targets(file, language, &SCRIPT_REFERENCE, text),
            Language::Style => self.path_targets(file, language, &STYLE_REFERENCE, text),
            Language::Html => self.path_targets(file, language, &HTML_REFERENCE, text),
            Language::Markdown => self.path_targets(file, language, &MARKDOWN_REFERENCE, text),
            Language::Manifest => {
                let mut targets = self.path_targets(file, language, &MANIFEST_REFERENCE, text);
                targets.extend(self.workspace_members(file, text));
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
            self.files.binary_search(&candidate).ok()
        })
    }

    /// Resolves every path that `references` captures in `text`.
    fn path_targets(
        &self,
        file: usize,
        language: Language,
        references: &Regex,
        text: &str,
    ) -> Vec<usize> {
        let folder = folder_of(&self.files[file]);
        let resolve = |reference: &str| {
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
        let capture = |captures: Captures| {
            let reference = captures.iter().skip(1).flatten().next()?;
            resolve(reference.as_str())
        };
        references.captures_iter(text).filter_map(capture).collect()
    }

    fn workspace_members(&self, file: usize, text: &str) -> Vec<usize> {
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
        let Some(members) = matcher("members") else {
            return Vec::new();
        };
        let excluded = matcher("exclude");
        let folder = folder_of(&self.files[file]);
        let is_member = |path: &PathBuf| {
            path.strip_prefix(folder).is_ok_and(|path| {
                let path = path.to_string_lossy();
                members.is_match(&path)
                    && !excluded.as_ref().is_some_and(|list| list.is_match(&path))
            })
        };
        (0..self.files.len())
            .filter(|&index| is_member(&self.files[index]))
            .collect()
    }

    fn python_targets(&self, file: usize, text: &str) -> Vec<usize> {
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

        let mut targets = Vec::new();
        let text = PYTHON_NOISE.replace_all(text, "");
        for import in PYTHON_IMPORT.captures_iter(&text) {
            if let Some(modules) = import.name("modules") {
                targets.extend(imported_names(modules.as_str()).filter_map(absolute));
                continue;
            }
            let (dots, module) = (import["dots"].len(), &import["module"]);
            let resolve = |module: &str| match dots {
                0 => absolute(module),
                _ => relative(dots, module),
            };
            // An imported name is either a module of its own or something the named module defines.
            targets.extend(imported_names(&import["names"]).filter_map(|name| {
                let submodule = match module {
                    "" => name.to_owned(),
                    _ => format!("{module}.{name}"),
                };
                resolve(&submodule).or_else(|| resolve(module))
            }));
        }
        targets
    }

    fn rust_targets(&self, file: usize, text: &str) -> Vec<usize> {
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
        let mut scope = RustScope {
            file,
            module: own.clone(),
            own,
            crate_root,
        };

        let mut targets = Vec::new();
        // The module around each brace that is still open.
        let mut outer = Vec::new();
        for token in RUST_TOKEN.captures_iter(text) {
            if let Some(reference) = token.name("file") {
                let path = follow(folder, reference.as_str());
                targets.extend(path.and_then(|path| self.find(&path, &[""])));
            } else if let Some(child) = token.name("child") {
                let module = scope.module.join(child.as_str());
                targets.extend(self.find(&module, Language::Rust.suffixes()));
            } else if let Some(inline) = token.name("inline") {
                outer.push(scope.module.clone());
                scope.module.push(inline.as_str());
            } else if let Some(tree) = token.name("tree") {
                let paths = use_paths(tree.as_str());
                targets.extend(paths.iter().filter_map(|path| self.rust_file(&scope, path)));
            } else if let Some(path) = token.name("path") {
                let path: Vec<_> = path.as_str().split("::").collect();
                targets.extend(self.rust_file(&scope, &path));
            } else if &token[0] == "{" {
                outer.push(scope.module.clone());
            } else if &token[0] == "}"
                && let Some(module) = outer.pop()
            {
                scope.module = module;
            }
        }
        targets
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
    fn rust_file(&self, scope: &RustScope, path: &[&str]) -> Option<usize> {
        let suffixes = Language::Rust.suffixes();
        let mut module = scope.module.clone();
        let mut names = path;
        while let [name @ ("crate" | "self" | "super"), rest @ ..] = names {
            match *name {
                "crate" => module = folder_of(&self.files[scope.crate_root?]).to_path_buf(),
                "super" => _ = module.pop(),
                _ => {}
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
struct RustScope {
    file: usize,
    /// The module that `file` defines.
    own: PathBuf,
    /// `own`, or an inline module inside it.
    module: PathBuf,
    crate_root: Option<usize>,
}

/// Flattens `a::{b, c::{self, D}}` into `a::b`, `a::c::self` and `a::c::D`.
fn use_paths(tree: &str) -> Vec<Vec<&str>> {
    let mut paths = Vec::new();
    let mut path = Vec::new();
    let mut prefixes = Vec::new();
    // Set while `path` ends in a name that is not a prefix of something already flattened.
    let mut is_leaf = false;
    for part in RUST_USE_PART.find_iter(tree) {
        match part.as_str() {
            "{" => {
                prefixes.push(path.len());
                is_leaf = false;
            }
            end @ ("," | "}") => {
                if is_leaf {
                    paths.push(path.clone());
                }
                path.truncate(prefixes.last().copied().unwrap_or(0));
                if end == "}" {
                    prefixes.pop();
                }
                is_leaf = false;
            }
            "*" => is_leaf = true,
            name if name.starts_with('/') || name.contains(char::is_whitespace) => {}
            name => {
                path.push(name);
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
    use super::{MAX_FILES, Snapshot, scan};
    use std::{
        env, fs,
        io::ErrorKind,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
        process,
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
    fn a_missing_folder_is_an_error() {
        let error = scan(Path::new("/nonexistent/globe")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn a_large_project_keeps_code_before_data() {
        let names: Vec<_> = (0..MAX_FILES).map(|n| format!("data/{n}.txt")).collect();
        let mut files: Vec<_> = names.iter().map(|name| (name.as_str(), "")).collect();
        files.extend([("z/deep/a.js", "import './b.js'"), ("z/deep/b.js", "")]);
        let project = Project::new("large", &files);

        let snapshot = project.scan();
        assert_eq!(snapshot.files.len(), MAX_FILES);
        assert!(snapshot.limited);
        assert_eq!(project.links(), ["z/deep/a.js -> z/deep/b.js"]);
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
}
