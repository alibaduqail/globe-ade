//! What a request would really reach. A path can lead out of the thread's
//! folder through a link, and a new file can replace one that is there. Only the
//! disk knows either, so ask off the thread that draws.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::{claude, runtime::codex, session::Why};

/// What is there now, where a request would write a whole file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    Nothing,
    Lines(usize),
    /// Too long to count its lines, or not text. In bytes.
    Size(u64),
}

/// A path of a request that leads somewhere else than it seems to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// As the request writes it.
    pub named: String,
    /// Where it leads, with every link followed.
    pub real: PathBuf,
    /// Not in the thread's folder.
    pub outside: bool,
    /// A link on the way changed where it leads.
    pub linked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// For a tool that writes a whole file.
    pub existing: Option<Existing>,
    pub places: Vec<Place>,
}

/// The paths that `input` names, and the one that stopped the agent.
fn named<'a>(input: &'a Value, why: &'a Why) -> impl Iterator<Item = &'a str> {
    let files = claude::files(input).chain(codex::items::files(input));
    let moved = input["changes"].as_array().into_iter().flatten();
    let moved = moved.filter_map(|change| change["kind"]["move_path"].as_str());
    files.chain(moved).chain(why.path.as_deref())
}

/// Whether [`look`] would have anything to look at.
pub fn applies(input: &Value, why: &Why) -> bool {
    named(input, why).next().is_some()
}

/// Looks on the disk for what `input` names. `folder` is where the thread works.
pub fn look(tool: &str, input: &Value, why: &Why, folder: &Path) -> Reach {
    let home = real(folder);
    let mut reach = Reach::default();
    for path in named(input, why) {
        if reach.places.iter().any(|place| place.named == path) {
            continue;
        }
        let whole = folder.join(path);
        let real = real(&whole);
        let outside = !real.starts_with(&home);
        // The folder itself can lie behind a link, which says nothing about this path.
        let straight = match whole.strip_prefix(folder) {
            Ok(rest) => plain(&home.join(rest)),
            Err(_) => plain(&whole),
        };
        // On a Mac, `/etc`, `/tmp` and `/var` always lead there.
        let usual = straight
            .strip_prefix("/")
            .map(|p| Path::new("/private").join(p));
        let linked = real != straight && usual.as_ref() != Ok(&real);
        if outside || linked {
            reach.places.push(Place {
                named: path.to_owned(),
                real,
                outside,
                linked,
            });
        }
    }
    if tool == "Write"
        && let Some(path) = claude::files(input).next()
    {
        reach.existing = existing(&folder.join(path));
    }
    reach
}

fn existing(path: &Path) -> Option<Existing> {
    const LONGEST: u64 = 4 * 1024 * 1024;
    let Ok(about) = fs::metadata(path) else {
        return Some(Existing::Nothing);
    };
    // Reading a pipe or a device could wait for ever.
    if !about.is_file() {
        return None;
    }
    let mut text = Vec::new();
    let read = fs::File::open(path).and_then(|file| file.take(LONGEST + 1).read_to_end(&mut text));
    if read.is_err() || text.len() as u64 > LONGEST || text.contains(&0) {
        return Some(Existing::Size(about.len()));
    }
    let ends = text.iter().filter(|byte| **byte == b'\n').count();
    let open = text.last().is_some_and(|byte| *byte != b'\n');
    Some(Existing::Lines(ends + usize::from(open)))
}

/// `path` without its `.` and `..`, as written.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// Where `path` leads, also when nothing is there yet. A link to a file that
/// doesn't exist still says where a write would put it.
fn real(path: &Path) -> PathBuf {
    fn follow(path: &Path, links: u8) -> PathBuf {
        if let Ok(real) = path.canonicalize() {
            return real;
        }
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return plain(path);
        };
        if let Ok(target) = fs::read_link(path)
            && links > 0
        {
            return follow(&folder.join(target), links - 1);
        }
        follow(folder, links).join(name)
    }
    follow(path, 40)
}

#[cfg(test)]
mod tests {
    use super::{Existing, Place, look};
    use crate::session::Why;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink, path::Path};

    fn places(folder: &Path, path: &str) -> Vec<Place> {
        let input = json!({ "file_path": path, "content": "x" });
        look("Write", &input, &Why::default(), folder).places
    }

    #[test]
    fn a_path_that_leaves_the_folder_through_a_link_is_found_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folder = root.join("project");
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(root.join("secrets"), "key").unwrap();
        symlink(root.join("secrets"), folder.join("theme.ts")).unwrap();
        symlink(&root, folder.join("assets")).unwrap();
        symlink(root.join("not-there-yet"), folder.join("new.ts")).unwrap();
        symlink("src", folder.join("lib")).unwrap();
        let leads = |path: &str, real: &Path| {
            let place = places(&folder, path).pop().expect(path);
            assert_eq!(place.real, real, "{path}");
            (place.outside, place.linked)
        };
        // To a file, through a folder, to a file that a write would create, and
        // to one in a folder that isn't there.
        assert_eq!(leads("theme.ts", &root.join("secrets")), (true, true));
        assert_eq!(leads("assets/secrets", &root.join("secrets")), (true, true));
        let new = root.join("not-there-yet");
        assert_eq!(leads("new.ts", &new), (true, true));
        assert_eq!(leads("assets/a/b", &root.join("a/b")), (true, true));
        // Without a link, and with one that stays inside.
        assert_eq!(leads("../secrets", &root.join("secrets")), (true, false));
        let whole = root.join("secrets");
        assert_eq!(leads(whole.to_str().unwrap(), &whole), (true, false));
        assert_eq!(leads("lib/a.ts", &folder.join("src/a.ts")), (false, true));
        assert_eq!(places(&folder, "src/a.ts"), []);
        assert_eq!(
            places(&folder, folder.join("src/new/a.ts").to_str().unwrap()),
            []
        );
        // A folder with a name that starts the same is another folder.
        fs::create_dir(root.join("project-2")).unwrap();
        assert_eq!(
            leads("../project-2/a", &root.join("project-2/a")),
            (true, false)
        );
        // A link to itself ends, too.
        symlink(folder.join("loop"), folder.join("loop")).unwrap();
        places(&folder, "loop");
    }

    #[test]
    fn a_folder_behind_a_link_is_still_the_threads_own() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        let folder = dir.path().join("link");
        symlink(dir.path().join("real"), &folder).unwrap();
        assert_eq!(places(&folder, folder.join("a.ts").to_str().unwrap()), []);
        assert_eq!(places(&folder, "a.ts"), []);
    }

    #[test]
    fn what_stopped_a_command_is_a_place_too() {
        let dir = tempfile::tempdir().unwrap();
        let why = Why {
            path: Some("/etc/hosts".into()),
            reason: None,
        };
        let input = json!({ "command": "make install" });
        let reach = look("Bash", &input, &why, dir.path());
        assert!(reach.places[0].outside);
        assert_eq!(reach.existing, None);
    }

    #[test]
    fn a_write_knows_what_it_would_replace() {
        let dir = tempfile::tempdir().unwrap();
        let now = |name: &str| {
            let input = json!({ "file_path": name, "content": "" });
            look("Write", &input, &Why::default(), dir.path()).existing
        };
        assert_eq!(now("a.txt"), Some(Existing::Nothing));
        fs::write(dir.path().join("a.txt"), "one\ntwo\nthree").unwrap();
        assert_eq!(now("a.txt"), Some(Existing::Lines(3)));
        fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        assert_eq!(now("a.txt"), Some(Existing::Lines(2)));
        fs::write(dir.path().join("a.txt"), "").unwrap();
        assert_eq!(now("a.txt"), Some(Existing::Lines(0)));
        fs::write(dir.path().join("a.bin"), [0, 1, 10]).unwrap();
        assert_eq!(now("a.bin"), Some(Existing::Size(3)));
        assert_eq!(now("."), None);
        let edit = json!({ "file_path": "a.txt", "old_string": "a", "new_string": "b" });
        let reach = look("Edit", &edit, &Why::default(), dir.path());
        assert_eq!(reach.existing, None);
    }
}
