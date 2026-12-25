//! Lists a folder that Git can't list. It reads one level after the other, so a
//! limit cuts off what lies deep and never the folders late in the alphabet.
use super::{Listing, MAX_FILES};
use ignore::{Match, gitignore::Gitignore};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Folders of downloaded packages and compiled code, by name.
const OUTPUT: &[&str] = &[
    "node_modules",
    "bower_components",
    "__pycache__",
    "site-packages",
    "DerivedData",
];
/// What such a folder holds when its name can be anything: a Python or conda
/// environment, the output of Cargo and other caches, and of CMake.
const MARKERS: &[&str] = &["pyvenv.cfg", "conda-meta", "CACHEDIR.TAG", "CMakeCache.txt"];
/// Projects whose tools write to a folder named `target`.
const TARGET: &[&str] = &["Cargo.toml", "pom.xml", "build.sbt"];

/// The most names to read before giving up on the rest.
const MAX_READ: usize = 4 * MAX_FILES;
/// One folder of pictures must not use up the list before the others are read.
const SHARE: usize = MAX_FILES / 50;

/// The ignore files of a folder, and of the folders above it.
struct Rules {
    own: Vec<Gitignore>,
    above: Option<Arc<Rules>>,
}

impl Rules {
    fn of(folder: &Path, above: Option<Arc<Rules>>) -> Arc<Self> {
        // The first one that says something counts.
        let own = [".ignore", ".gitignore", ".git/info/exclude"];
        let own = own.map(|name| folder.join(name)).into_iter();
        let own = own.filter(|file| file.is_file()).map(|file| {
            // A rule is relative to the folder of its file, which is not `.git/info`.
            let mut rules = ignore::gitignore::GitignoreBuilder::new(folder);
            rules.add(file);
            rules.build().unwrap_or_else(|_| Gitignore::empty())
        });
        Arc::new(Self {
            own: own.collect(),
            above,
        })
    }

    fn ignore(&self, path: &Path, folder: bool) -> bool {
        for rules in &self.own {
            match rules.matched(path, folder) {
                Match::Ignore(_) => return true,
                Match::Whitelist(_) => return false,
                Match::None => {}
            }
        }
        let above = self.above.as_ref();
        above.is_some_and(|above| above.ignore(path, folder))
    }
}

/// Lists what is at `within` or below it.
pub(super) fn walk(root: &Path, within: &[PathBuf], most: usize) -> Result<Listing, String> {
    let mut listing = Listing::default();
    // Files that go in only if there is room at the end.
    let mut rest = Vec::new();
    let mut read = 0;
    let mut level = Vec::new();
    for start in within {
        let mut rules = None;
        let above = start.ancestors().skip(1).collect::<Vec<_>>();
        for folder in above.into_iter().rev() {
            rules = Some(Rules::of(&root.join(folder), rules));
        }
        match root.join(start).symlink_metadata().map(|f| f.file_type()) {
            _ if !start.as_os_str().is_empty() && skips(root, start, rules.as_deref()) => {
                listing.skipped.insert(start.clone());
            }
            Ok(kind) if kind.is_dir() => level.push((start.clone(), rules)),
            Ok(kind) => add(&mut listing, root, start.clone(), kind),
            Err(_) => {}
        }
    }
    while !level.is_empty() {
        let mut next = Vec::new();
        for (folder, above) in level {
            if read >= MAX_READ || listing.paths.len() >= most {
                listing.limited = true;
                break;
            }
            // One unreadable folder should not hide the rest.
            let Ok(entries) = fs::read_dir(root.join(&folder)) else {
                continue;
            };
            let entries = entries.flatten().take(MAX_READ);
            let mut entries: Vec<_> = entries
                .filter_map(|entry| Some((entry.file_name(), entry.file_type().ok()?)))
                .collect();
            read += entries.len();
            let has = |name: &str| entries.iter().any(|(other, _)| other == name);
            if !folder.as_os_str().is_empty() && MARKERS.iter().any(|name| has(name)) {
                listing.skipped.insert(folder);
                continue;
            }
            let builds = TARGET.iter().any(|name| has(name));
            entries.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
            let rules = Rules::of(&root.join(&folder), above);
            let mut files = 0;
            for (name, kind) in entries {
                if name.as_encoded_bytes().starts_with(b".") {
                    continue;
                }
                let path = folder.join(&name);
                if is_output(&name.to_string_lossy(), builds)
                    || rules.ignore(&root.join(&path), kind.is_dir())
                {
                    listing.skipped.insert(path);
                } else if kind.is_dir() {
                    next.push((path, rules.clone()));
                } else if files < SHARE {
                    files += 1;
                    add(&mut listing, root, path, kind);
                } else if kind.is_file() {
                    rest.push(path);
                }
            }
        }
        // The first folder of each parent, then the second of each, and so on.
        let mut turns = HashMap::<PathBuf, usize>::new();
        let mut ordered: Vec<_> = next
            .into_iter()
            .map(|(path, rules)| {
                let parent = path.parent().unwrap_or(Path::new(""));
                let turn = turns.entry(parent.to_owned()).or_default();
                *turn += 1;
                (*turn, path, rules)
            })
            .collect();
        ordered.sort_by_key(|(turn, ..)| *turn);
        level = ordered
            .into_iter()
            .map(|(_, path, rules)| (path, Some(rules)))
            .collect();
    }
    let room = most.saturating_sub(listing.paths.len());
    listing.limited |= rest.len() > room;
    listing.paths.extend(rest.into_iter().take(room));
    Ok(listing.finish(most))
}

fn add(listing: &mut Listing, root: &Path, path: PathBuf, kind: fs::FileType) {
    if kind.is_symlink()
        && let Ok(target) = fs::read_link(root.join(&path))
    {
        listing.links.insert(path.clone(), target);
        listing.paths.push(path);
    } else if kind.is_file() {
        listing.paths.push(path);
    }
}

fn skips(root: &Path, path: &Path, rules: Option<&Rules>) -> bool {
    let place = root.join(path);
    let folder = place.is_dir();
    is_output_folder(root, path) || rules.is_some_and(|rules| rules.ignore(&place, folder))
}

/// Whether a folder is output by its name. `builds` says that a project whose
/// tools write to `target` is beside it.
fn is_output(name: &str, builds: bool) -> bool {
    OUTPUT.contains(&name) || name == "target" && builds
}

fn is_output_folder(root: &Path, folder: &Path) -> bool {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let place = root.join(folder);
    let beside = place.parent().unwrap_or(&place);
    let builds = name == "target" && TARGET.iter().any(|file| beside.join(file).is_file());
    is_output(&name, builds) || MARKERS.iter().any(|file| place.join(file).exists())
}

/// The highest folder above a new file that holds packages or output. `known`
/// remembers the answers, because thousands of files share a folder.
pub(super) fn output_above(
    root: &Path,
    file: &Path,
    known: &mut HashMap<PathBuf, bool>,
) -> Option<PathBuf> {
    let mut above: Vec<_> = file.ancestors().skip(1).collect();
    above.pop();
    let output = above.into_iter().rev().find(|folder| {
        if let Some(known) = known.get(*folder) {
            return *known;
        }
        let output = is_output_folder(root, folder);
        known.insert((*folder).to_owned(), output);
        output
    });
    output.map(Path::to_owned)
}
