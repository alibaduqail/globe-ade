//! What Git knows about the files of a folder, without opening any of them.
use super::{checkout_root, command::git};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// What the index holds below a folder. Every path is relative to that folder.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tracked {
    pub files: Vec<PathBuf>,
    pub links: Vec<PathBuf>,
    /// Submodules. Their files are in an index of their own.
    pub repositories: Vec<PathBuf>,
}

/// How the folder differs from the index, as far as the list of files goes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Untracked {
    /// New files and links. A folder in here is a repository of its own.
    pub new: Vec<PathBuf>,
    /// The highest files and folders that an ignore rule covers.
    pub ignored: Vec<PathBuf>,
    /// Files of the index that are gone, or something else by now.
    pub gone: Vec<PathBuf>,
}

/// Reads only the index, which takes 30 ms for 40,000 files. `within` limits it
/// to a few paths. Beyond 150,000 files the answer is too long, and refused.
pub fn tracked(folder: &Path, within: &[PathBuf]) -> Result<Tracked, String> {
    let output = git(folder, &command(&["ls-files", "-z", "--stage"], within))?;
    let mut found = Tracked::default();
    for entry in entries(&output) {
        // `100644 <hash> 0<tab>name`, once for each side of a conflict.
        let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let list = match &entry[..entry.len().min(6)] {
            b"120000" => &mut found.links,
            b"160000" => &mut found.repositories,
            _ => &mut found.files,
        };
        let path = path(&entry[tab + 1..]);
        if list.last() != Some(&path) {
            list.push(path);
        }
    }
    Ok(found)
}

/// Looks through the whole folder, or only at the paths in `within`.
pub fn untracked(folder: &Path, within: &[PathBuf]) -> Result<Untracked, String> {
    let look = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        "--no-renames",
        "--ignore-submodules=all",
    ];
    let output = git(folder, &command(&look, within))?;
    // Unlike `ls-files`, this names every path from the root of the checkout.
    let above = checkout_root(folder)
        .and_then(|root| folder.strip_prefix(root).ok())
        .unwrap_or(Path::new(""));
    let mut found = Untracked::default();
    for entry in entries(&output) {
        let Some((state, name)) = entry.split_at_checked(3) else {
            continue;
        };
        let name = path(name);
        if state == b"!! " && above.starts_with(&name) {
            return Err("Git ignores this folder.".into());
        }
        let Ok(name) = name.strip_prefix(above) else {
            continue;
        };
        match state {
            b"?? " => found.new.push(name.to_owned()),
            b"!! " => found.ignored.push(name.to_owned()),
            [_, b'D' | b'T', _] => found.gone.push(name.to_owned()),
            _ => {}
        }
    }
    Ok(found)
}

fn command<'a>(args: &'a [&'a str], within: &'a [PathBuf]) -> Vec<&'a OsStr> {
    let mut command: Vec<_> = args.iter().map(OsStr::new).collect();
    command.push(OsStr::new("--"));
    if within.is_empty() {
        command.push(OsStr::new("."));
    }
    command.extend(within.iter().map(|path| path.as_os_str()));
    command
}

fn entries(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output.split(|byte| *byte == 0).filter(|e| !e.is_empty())
}

/// Git writes a slash after the name of a folder.
fn path(name: &[u8]) -> PathBuf {
    let name = name.strip_suffix(b"/").unwrap_or(name);
    OsString::from(OsStr::from_bytes(name)).into()
}

#[cfg(test)]
mod tests {
    use super::{Tracked, Untracked, tracked, untracked};
    use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

    fn git(dir: &Path, args: &[&str]) {
        let mut git = Command::new("/usr/bin/git");
        git.args(["-c", "user.name=a", "-c", "user.email=a@example.com"]);
        let status = git.args(args).current_dir(dir).status().unwrap();
        assert!(status.success(), "{args:?}");
    }

    #[test]
    fn names_what_is_listed_new_ignored_and_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "-q"]);
        for (path, text) in [
            (".gitignore", "dist/\n*.log\n"),
            ("app/a.ts", ""),
            ("app/größe b.ts", ""),
            ("app/old.ts", ""),
            ("top.ts", ""),
        ] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), text).unwrap();
        }
        symlink("a.ts", root.join("app/link")).unwrap();
        git(root, &["add", "-A"]);
        fs::remove_file(root.join("app/old.ts")).unwrap();
        fs::create_dir_all(root.join("app/dist/assets")).unwrap();
        for new in ["app/dist/assets/x.js", "app/debug.log", "app/new.ts"] {
            fs::write(root.join(new), "").unwrap();
        }
        fs::create_dir(root.join("app/other")).unwrap();
        git(&root.join("app/other"), &["init", "-q"]);
        fs::write(root.join("app/other/file"), "").unwrap();

        // Also from a folder inside the checkout, which a space can be.
        let app = root.join("app");
        let index = tracked(&app, &[]).unwrap();
        assert_eq!(
            index,
            Tracked {
                files: ["a.ts", "größe b.ts", "old.ts"].map(Into::into).into(),
                links: vec!["link".into()],
                repositories: vec![],
            }
        );
        let rest = untracked(&app, &[]).unwrap();
        assert_eq!(
            rest,
            Untracked {
                new: ["new.ts", "other"].map(Into::into).into(),
                ignored: ["debug.log", "dist"].map(Into::into).into(),
                gone: vec!["old.ts".into()],
            }
        );
        // One path deep inside an ignored folder names that folder.
        let within = ["dist/assets/x.js".into(), "a.ts".into()];
        assert_eq!(
            untracked(&app, &within).unwrap().ignored,
            [Path::new("dist")]
        );
        assert_eq!(tracked(&app, &within).unwrap().files, [Path::new("a.ts")]);
        // A project inside an ignored folder is not an empty one.
        assert!(untracked(&app.join("dist/assets"), &[]).is_err());
    }
}
