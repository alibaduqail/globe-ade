//! Explorer, mentions and quick-open share one relative path format.
use ignore::WalkBuilder;
use rustix::fs::{Mode, OFlags, open, openat};
use std::{
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub const MAX_FILES: usize = 20_000;
const PREVIEW_BYTES: usize = 128 * 1024;

#[expect(
    clippy::disallowed_methods,
    reason = "callers scan on a background thread"
)]
pub fn scan(root: &Path) -> Result<Vec<PathBuf>, String> {
    if !root.is_dir() || root.is_symlink() {
        return Err("The working folder is unavailable.".into());
    }
    let mut paths = Vec::new();
    let walk = WalkBuilder::new(root)
        // Inside a repository, stop at its root like Git does. A folder outside Git
        // still honors its own ignore files.
        .require_git(globe_core::git::checkout_root(root).is_some())
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.')
                && !matches!(
                    &*name,
                    "node_modules" | "target" | "DerivedData" | "__pycache__"
                )
        })
        .build();
    for entry in walk {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) if e.depth() == Some(0) => {
                return Err(format!("Couldn’t list the folder. {e}"));
            }
            // One unreadable subfolder should not hide the rest.
            Err(_) => continue,
        };
        if entry.file_type().is_some_and(|t| t.is_file())
            && let Ok(path) = entry.path().strip_prefix(root)
            && path.to_str().is_some_and(|s| !s.contains(char::is_control))
        {
            paths.push(path.to_owned());
            if paths.len() == MAX_FILES {
                break;
            }
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

// Walk descriptors instead of reopening a canonical path. Even a directory changed
// into a symlink after scanning must not redirect a preview outside the checkout.
fn open_relative(root: &Path, path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut dir = open(root, flags | OFlags::DIRECTORY, Mode::empty())?;
    let mut components = path.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        if components.peek().is_none() {
            let file = File::from(openat(&dir, name, flags, Mode::empty())?);
            if file.metadata()?.is_file() {
                return Ok(file);
            }
            break;
        }
        dir = openat(&dir, name, flags | OFlags::DIRECTORY, Mode::empty())?;
    }
    Err(io::Error::other(
        "Choose a regular file inside this folder.",
    ))
}

pub fn preview(root: &Path, relative: &Path) -> Result<String, String> {
    let mut bytes = Vec::new();
    open_relative(root, relative)
        .and_then(|file| file.take(PREVIEW_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Couldn’t open the file. {e}"))?;
    let truncated = bytes.len() > PREVIEW_BYTES;
    bytes.truncate(PREVIEW_BYTES);
    let binary = "Preview supports UTF-8 text files only.";
    if bytes.contains(&0) {
        return Err(binary.into());
    }
    if let Err(error) = std::str::from_utf8(&bytes) {
        if !truncated || error.error_len().is_some() {
            return Err(binary.into());
        }
        bytes.truncate(error.valid_up_to());
    }
    let mut text = String::from_utf8(bytes).map_err(|_| binary)?;
    if truncated {
        text.push_str("\n… Preview limited to 128 KiB.");
    }
    Ok(text)
}

pub fn mention(path: &Path) -> String {
    let name = path.to_string_lossy();
    if name.contains(char::is_whitespace) || name.contains(['"', '\\']) {
        format!("@{}", serde_json::Value::String(name.into_owned()))
    } else {
        format!("@{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::{PREVIEW_BYTES, mention, preview, scan};
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::{Path, PathBuf},
        process::Command,
    };
    #[test]
    fn ignored_hidden_and_redirected_files_stay_out() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join(".gitignore"), "deps\n").unwrap();
        fs::write(root.join("deps"), "ignored").unwrap();
        fs::write(root.join(".env"), "private").unwrap();
        fs::write(root.join("src/my file"), "plain").unwrap();
        symlink("src/my file", root.join("redirect")).unwrap();
        assert_eq!(scan(&root).unwrap(), [PathBuf::from("src/my file")]);
        assert_eq!(mention(Path::new("src/my file")), r#"@"src/my file""#);
        assert_eq!(preview(&root, Path::new("src/my file")).unwrap(), "plain");
        assert!(preview(&root, Path::new("redirect")).is_err());
        fs::rename(root.join("src"), tmp.path().join("moved")).unwrap();
        symlink(tmp.path().join("moved"), root.join("src")).unwrap();
        for path in ["src/my file", "../moved/my file", "/etc/hosts", "src"] {
            assert!(preview(&root, Path::new(path)).is_err());
        }
    }
    #[test]
    fn an_unreadable_folder_leaves_the_other_files_listed() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("main.rs"), "").unwrap();
        let locked = tmp.path().join("database");
        fs::create_dir(&locked).unwrap();
        let unlocked = fs::metadata(&locked).unwrap().permissions();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let files = scan(tmp.path());
        fs::set_permissions(&locked, unlocked).unwrap();
        assert_eq!(files.unwrap(), [PathBuf::from("main.rs")]);
    }
    #[test]
    fn ignore_rules_above_a_repository_do_not_hide_its_files() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(".gitignore"), "*\n").unwrap();
        let repo = home.path().join("repo");
        let init = Command::new("/usr/bin/git")
            .args(["init", "-q"])
            .arg(&repo)
            .status();
        assert!(init.unwrap().success());
        fs::write(repo.join(".gitignore"), "build\n").unwrap();
        for file in ["main.rs", "build"] {
            fs::write(repo.join(file), "").unwrap();
        }
        assert_eq!(scan(&repo).unwrap(), [PathBuf::from("main.rs")]);
    }
    #[test]
    fn preview_rejects_binary_and_truncates_at_utf8_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let path = Path::new("file");
        fs::write(tmp.path().join(path), [0, 1]).unwrap();
        assert!(preview(tmp.path(), path).is_err());
        fs::write(tmp.path().join(path), "a".repeat(PREVIEW_BYTES - 1) + "本").unwrap();
        assert!(preview(tmp.path(), path).unwrap().ends_with("128 KiB."));
    }
}
