//! The thread record is the authority for an independent repository. A gitfile
//! can confirm the registration, but it can never nominate the source.
use super::{NestedWorktree, check_parent};
use crate::{
    git::{
        Target, checkout_root,
        command::git,
        linked_target,
        worktree::{Checkout, Place, repository_of},
    },
    readable::visible,
    workspace_files::{open_physical_root, open_relative},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

const CHANGED: &str = "The attached repository or its checkout changed. Review Repositories again.";
const INVALID: &str = "Choose a standalone Git repository outside the project and this worktree.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Directory {
    device: u64,
    inode: u64,
    created: Option<SystemTime>,
}

impl Directory {
    fn read(path: &Path) -> Result<Self, String> {
        let info = open_physical_root(path)
            .and_then(|dir| dir.metadata())
            .map_err(|_| CHANGED)?;
        Ok(Self {
            device: info.dev(),
            inode: info.ino(),
            created: info.created().ok(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Source {
    project: PathBuf,
    pub(super) relative: PathBuf,
    folder: Directory,
    admin: Directory,
    outer: Directory,
    outer_admin: Directory,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Companion {
    source: Source,
    checkout: Directory,
    registration: Directory,
    admin: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    source: Source,
    source_head: String,
    source_branch: Option<String>,
    outer_head: String,
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

impl Source {
    pub(super) fn read(parent: &Target, project: &Path) -> Result<Self, String> {
        let name = project.file_name().and_then(OsStr::to_str).ok_or(INVALID)?;
        if "repos/".len() + name.len() > 160
            || name.trim() != name
            || name.starts_with(['.', '-'])
            || name.ends_with('.')
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_. ".contains(&c))
        {
            return Err("Choose a repository with a simple folder name.".into());
        }
        let (main, common, _) = repository_of(&parent.project)?;
        let admin = project.join(".git");
        if !project.is_absolute()
            || project
                .to_str()
                .is_none_or(|s| s.chars().any(char::is_control) || visible(s) != s)
            || project.canonicalize().map_err(|_| INVALID)?.as_os_str() != project.as_os_str()
            || overlaps(project, &main)
            || overlaps(project, &parent.root)
            || admin == common
            || project.parent().and_then(checkout_root).is_some()
            || !admin.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !admin
                .join("commondir")
                .symlink_metadata()
                .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            return Err(INVALID.into());
        }
        match admin.join("worktrees").symlink_metadata() {
            Ok(m) if m.is_dir() => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => return Err(INVALID.into()),
        }
        Ok(Self {
            project: project.to_owned(),
            relative: Path::new("repos").join(name),
            folder: Directory::read(project)?,
            admin: Directory::read(&admin)?,
            outer: Directory::read(&parent.root)?,
            outer_admin: Directory::read(&Checkout::open(&parent.root)?.git_dir)?,
        })
    }

    fn check(&self, parent: &Target) -> Result<(), String> {
        if &Self::read(parent, &self.project)? != self {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    fn check_destination(&self, cwd: &Path, root: &Path) -> Result<(), String> {
        if cwd.join(&self.relative) != root
            || Directory::read(checkout_root(cwd).ok_or(CHANGED)?)? != self.outer
        {
            return Err(CHANGED.into());
        }
        check_parent(cwd, root)?;
        // A deletion in the working tree or index must not make a path vacant.
        let paths = git(
            cwd,
            &["ls-files", "-z", "--with-tree=HEAD", "--", "repos"].map(OsStr::new),
        )?;
        let relative = self.relative.as_os_str().as_encoded_bytes();
        if paths.split(|&c| c == 0).any(|name| {
            name.eq_ignore_ascii_case(b"repos")
                || name
                    .get(..relative.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(relative))
                    && matches!(name.get(relative.len()).copied(), None | Some(b'/'))
        }) {
            return Err("This worktree tracks files at the repository destination.".into());
        }
        Ok(())
    }

    fn registered(&self, root: &Path) -> Result<bool, String> {
        let list = git(
            &self.project,
            &["worktree", "list", "--porcelain", "-z"].map(OsStr::new),
        )?;
        Ok(list.split(|&c| c == 0).any(|field| {
            field.strip_prefix(b"worktree ") == Some(root.as_os_str().as_encoded_bytes())
        }))
    }
}

impl Review {
    pub fn project(&self) -> &Path {
        &self.source.project
    }

    pub(super) fn new(
        source: Source,
        outer: &Place,
        checked: &Place,
        root: &Path,
    ) -> Result<Self, String> {
        source.check_destination(&outer.cwd, root)?;
        if source.registered(root)? {
            return Err("Git already has a worktree registered at this destination.".into());
        }
        Ok(Self {
            source,
            source_head: checked.head()?,
            source_branch: checked.branch.clone(),
            outer_head: outer.head()?,
        })
    }

    pub(super) fn recheck(&self, parent: &Target) -> Result<(), String> {
        self.source.check(parent)
    }

    pub(super) fn created(&self, parent: &Target, target: &Target) -> Result<Companion, String> {
        self.recheck(parent)?;
        let pin = Companion::read(&self.source, &target.root)?;
        let linked = linked_target(&target.project, &target.root, Some(&target.tree.branch))?;
        if linked.root != target.root
            || linked.tree.start != target.tree.start
            || !self.source.registered(&target.root)?
        {
            return Err(CHANGED.into());
        }
        Ok(pin)
    }
}

fn line(root: &Path, name: &str) -> Result<String, String> {
    let file = open_physical_root(root)
        .and_then(|dir| open_relative(&dir, Path::new(name)))
        .map_err(|_| CHANGED)?;
    let info = file.metadata().map_err(|_| CHANGED)?;
    if info.nlink() != 1 || info.len() > 65536 {
        return Err(CHANGED.into());
    }
    let mut value = String::new();
    file.take(65537)
        .read_to_string(&mut value)
        .map_err(|_| CHANGED)?;
    if value.ends_with('\n') {
        value.pop();
    }
    if value.chars().any(char::is_control) || value.len() > 65536 {
        return Err(CHANGED.into());
    }
    Ok(value)
}

impl Companion {
    pub fn relative(&self) -> &Path {
        &self.source.relative
    }

    pub fn project(&self) -> &Path {
        &self.source.project
    }

    fn read(source: &Source, root: &Path) -> Result<Self, String> {
        let marker = line(root, ".git")?;
        let path = Path::new(marker.strip_prefix("gitdir: ").ok_or(CHANGED)?);
        let admin = source
            .project
            .join(".git/worktrees")
            .join(path.file_name().ok_or(CHANGED)?);
        // Compare the complete spelling before opening anything named by the gitfile.
        if path.as_os_str() != admin.as_os_str()
            || line(&admin, "commondir")? != "../.."
            || OsStr::new(&line(&admin, "gitdir")?) != root.join(".git").as_os_str()
        {
            return Err(CHANGED.into());
        }
        Ok(Self {
            source: source.clone(),
            checkout: Directory::read(root)?,
            registration: Directory::read(&admin)?,
            admin,
        })
    }
}

impl Target {
    pub(super) fn check_available(&self, project: &Path, relative: &Path) -> Result<(), String> {
        if self.tree.companions.iter().any(|pin| {
            overlaps(pin.project(), project)
                || overlaps(
                    Path::new(&pin.relative().as_os_str().to_ascii_lowercase()),
                    Path::new(&relative.as_os_str().to_ascii_lowercase()),
                )
        }) {
            return Err("This repository or its destination is already attached.".into());
        }
        Ok(())
    }

    pub fn with_companion(&self, companion: Companion) -> Result<Self, String> {
        self.check_available(companion.project(), companion.relative())?;
        let root = self.root.join(&self.tree.subdir).join(companion.relative());
        let mut updated = self.clone();
        updated.tree.companions.push(companion);
        NestedWorktree::existing(&updated, &root)?;
        Ok(updated)
    }

    pub(in crate::git) fn companion_at(&self, root: &Path) -> Result<Option<&Companion>, String> {
        if self.tree.companions.is_empty() {
            return Ok(None);
        }
        let cwd = self.root.join(&self.tree.subdir);
        let relative = root.strip_prefix(&cwd).map_err(|_| CHANGED)?;
        let mut entries = self.tree.companions.iter().filter(|pin| {
            pin.relative()
                .as_os_str()
                .eq_ignore_ascii_case(relative.as_os_str())
        });
        let Some(pin) = entries.next() else {
            return Ok(None);
        };
        if entries.next().is_some() || pin.relative() != relative {
            return Err(CHANGED.into());
        }
        pin.source.check(self)?;
        pin.source.check_destination(&cwd, root)?;
        if &Companion::read(&pin.source, root)? != pin {
            return Err(CHANGED.into());
        }
        Ok(Some(pin))
    }
}
