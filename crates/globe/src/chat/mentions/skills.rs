//! Read only an explicitly chosen skill. Resolve project children through opened
//! directories so a link swapped in during selection cannot redirect a read.
use crate::accounts::Provider;
use rustix::{
    fd::OwnedFd,
    fs::{self, Dir, Mode, OFlags},
};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 256 * 1024;
const UNAVAILABLE: &str =
    "Couldn’t read a complete local skill. Your draft is unchanged. Use $ to invoke it instead.";

fn flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
}

pub(super) fn valid(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 160
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.".contains(c))
}

fn directory(root: &Path, parts: &[&str]) -> io::Result<OwnedFd> {
    let mode = flags() | OFlags::DIRECTORY;
    let mut dir = fs::open(root, mode, Mode::empty())?;
    for part in parts {
        dir = fs::openat(&dir, *part, mode, Mode::empty())?;
    }
    Ok(dir)
}

fn project_dir(provider: Provider, root: &Path) -> io::Result<OwnedFd> {
    let folder = match provider {
        Provider::Claude => ".claude",
        Provider::Codex => ".agents",
        Provider::Acp => return Err(io::ErrorKind::NotFound.into()),
    };
    directory(root, &[folder, "skills"])
}

fn open(dir: &OwnedFd, name: &str) -> io::Result<File> {
    if !valid(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let folder = fs::openat(dir, name, flags() | OFlags::DIRECTORY, Mode::empty())?;
    let file = File::from(fs::openat(folder, "SKILL.md", flags(), Mode::empty())?);
    let info = file.metadata()?;
    if !info.is_file() || info.len() > MAX_BYTES as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub(super) fn project_names(provider: Provider, root: &Path) -> Vec<String> {
    let Some(dir) = project_dir(provider, root).ok() else {
        return vec![];
    };
    let Ok(names) = Dir::read_from(&dir) else {
        return vec![];
    };
    let mut names: Vec<String> = names
        .take(512)
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_str().ok()?;
            open(&dir, name).ok()?;
            Some(name.to_owned())
        })
        .collect();
    names.sort_unstable();
    names
}

fn personal(provider: Provider, name: &str) -> io::Result<File> {
    let home = std::env::home_dir().ok_or(io::ErrorKind::NotFound)?;
    let (variable, default) = match provider {
        Provider::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
        Provider::Codex => ("CODEX_HOME", ".codex"),
        Provider::Acp => return Err(io::ErrorKind::NotFound.into()),
    };
    let root = std::env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(default));
    let root = root
        .strip_prefix("~/")
        .map_or_else(|_| root.clone(), |part| home.join(part));
    if !root.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let first = directory(&root, &["skills"]).and_then(|dir| open(&dir, name));
    if provider != Provider::Codex
        || !matches!(&first,Err(err) if err.kind()==io::ErrorKind::NotFound)
    {
        return first;
    }
    let shared = directory(&home, &[".agents", "skills"]).and_then(|dir| open(&dir, name));
    if !matches!(&shared,Err(err) if err.kind()==io::ErrorKind::NotFound) {
        return shared;
    }
    open(&directory(&root, &["skills", ".system"])?, name)
}

pub(super) fn read(
    provider: Provider,
    project: Option<&Path>,
    name: &str,
) -> Result<String, &'static str> {
    if !valid(name) {
        return Err(UNAVAILABLE);
    }
    let file = match project {
        Some(root) => project_dir(provider, root).and_then(|dir| open(&dir, name)),
        None => personal(provider, name),
    }
    .map_err(|_| UNAVAILABLE)?;
    let mut text = String::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| UNAVAILABLE)?;
    if text.len() > MAX_BYTES
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return Err(UNAVAILABLE);
    }
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines = normalized.lines();
    let body = if lines.next().is_some_and(|s| s.trim_end() == "---") {
        loop {
            let line = lines.next().ok_or(UNAVAILABLE)?;
            if matches!(line.trim_end(), "---" | "...") {
                break;
            }
            if let Some(("user-invocable", value)) = line.split_once(':')
                && value.split('#').next().is_some_and(|v| {
                    v.trim()
                        .trim_matches(['"', '\''])
                        .eq_ignore_ascii_case("false")
                })
            {
                return Err("This skill is available only to the agent. Your draft is unchanged.");
            }
        }
        lines.collect::<Vec<_>>().join("\n")
    } else {
        normalized
    };
    let body = body.trim();
    if body.is_empty() {
        Err(UNAVAILABLE)
    } else {
        Ok(body.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn project_expansion_returns_only_the_selected_markdown_body() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join(".claude/skills");
        let skill = base.join("bake");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "\u{feff}---\r\nname: bake\r\n...\r\n\r\n# Recipe\r\nMeasure twice.\r\n",
        )
        .unwrap();
        symlink(&skill, base.join("alias")).unwrap();
        assert_eq!(project_names(Provider::Claude, root.path()), ["bake"]);
        assert_eq!(
            read(Provider::Claude, Some(root.path()), "bake").unwrap(),
            "# Recipe\nMeasure twice."
        );
        assert!(read(Provider::Codex, Some(root.path()), "bake").is_err());
        assert!(read(Provider::Claude, Some(root.path()), "alias").is_err());
        assert!(read(Provider::Claude, Some(root.path()), "../bake").is_err());
        let path = skill.join("SKILL.md");
        fs::remove_file(&path).unwrap();
        let other = root.path().join("other");
        fs::write(&other, "outside").unwrap();
        symlink(&other, &path).unwrap();
        assert!(read(Provider::Claude, Some(root.path()), "bake").is_err());
    }

    #[test]
    fn hidden_truncated_or_incomplete_skills_do_not_expand() {
        let root = tempfile::tempdir().unwrap();
        let skill = root.path().join(".agents/skills/bake");
        fs::create_dir_all(&skill).unwrap();
        for contents in [
            b"---\nuser-invocable: false\n---\nPrivate".to_vec(),
            b"---\nname: Never closed".to_vec(),
            b"---\nname: No body\n---\n".to_vec(),
            vec![b'a'; MAX_BYTES + 1],
            vec![0, 0, 0],
            vec![0xff],
        ] {
            fs::write(skill.join("SKILL.md"), contents).unwrap();
            assert!(read(Provider::Codex, Some(root.path()), "bake").is_err());
        }
    }
}
