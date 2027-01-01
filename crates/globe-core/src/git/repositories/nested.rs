//! Linked checkouts in a thread. Only explicitly reviewed independent
//! repositories have a source outside the project.
mod companion;
use super::without_filters;
use crate::git::{
    RepositoryScope, Stop, Target, Workspace, Worktree,
    command::{run, saved, stoppable, succeeded, text},
    linked_target,
    worktree::{lock_now, tip},
};
pub use companion::{Companion, Review as CompanionReview};
use companion::{Review, Source};
use std::{
    ffi::OsStr,
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NestedWorktree {
    parent: Target,
    source: Workspace,
    target: Target,
    origin: Origin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Origin {
    Nested,
    Independent(Box<Review>),
    Existing,
}

fn relative<'a>(path: &'a Path, root: &Path) -> Result<&'a Path, String> {
    let invalid = "Select a repository inside this project.";
    let subpath = path.strip_prefix(root).map_err(|_| invalid)?;
    if !(1..=2).contains(&subpath.components().count())
        || subpath.components().any(|c| !matches!(c, Component::Normal(name)
            if !name.eq_ignore_ascii_case(".git") && name.to_str().is_some_and(|s| !s.chars().any(char::is_control))))
    {
        return Err(invalid.into());
    }
    Ok(subpath)
}

fn base(
    source: &Path,
    preferred: Option<&str>,
    current: Option<&str>,
) -> Result<(Option<String>, String), String> {
    let origin = run(
        source,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"].map(OsStr::new),
    )?;
    let name = std::str::from_utf8(&origin.stdout)
        .ok()
        .and_then(|s| s.trim_end().strip_prefix("refs/remotes/origin/"));
    for branch in [preferred, name, Some("main"), Some("master"), current]
        .into_iter()
        .flatten()
    {
        if let Some(start) = tip(source, branch)? {
            return Ok((Some(branch.to_owned()), start));
        }
    }
    Ok((
        None,
        text(
            source,
            &["rev-parse", "--verify", "HEAD^{commit}"].map(OsStr::new),
        )?,
    ))
}

fn check_parent(parent: &Path, path: &Path) -> Result<(), String> {
    let up = path.parent().ok_or("Missing worktree parent folder.")?;
    if up != parent {
        match up.symlink_metadata() {
            Ok(meta) if meta.is_dir() && up.canonicalize().as_deref().ok() == Some(up) => {
                if !matches!(up.join(".git").symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
                {
                    return Err("The checkout path crosses another repository.".into());
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => return Err("The parent of this repository is a link or a file.".into()),
        }
    }
    Ok(())
}

fn destination(parent: &Path, path: &Path, submodule: bool) -> Result<(), String> {
    check_parent(parent, path)?;
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        // Git leaves an empty directory for an uninitialized gitlink.
        Ok(meta)
            if submodule
                && meta.is_dir()
                && path.read_dir().is_ok_and(|mut e| e.next().is_none()) =>
        {
            Ok(())
        }
        _ => Err("This thread already has a file or folder at that path.".into()),
    }
}

impl NestedWorktree {
    pub fn plan(parent: &Target, project: &Path) -> Result<Self, String> {
        let relative = relative(project, &parent.project)?;
        Self::plan_at(parent, project, relative, None)
    }

    pub fn plan_independent(parent: &Target, project: &Path) -> Result<Self, String> {
        let source = Source::read(parent, project)?;
        let relative = source.relative.clone();
        Self::plan_at(parent, project, &relative, Some(source))
    }

    fn plan_at(
        parent: &Target,
        project: &Path,
        relative: &Path,
        independent: Option<Source>,
    ) -> Result<Self, String> {
        parent.check_available(project, relative)?;
        let outer = Workspace::Worktree(parent.clone());
        let folder = outer.place()?;
        if folder.cwd != outer.path() {
            return Err("The project is missing on this branch.".into());
        }
        let branch = folder.on_branch()?.to_owned();
        let source = Workspace::repository(project)?;
        let checked = source.place()?;
        checked.head()?;
        if tip(project, &branch)?.is_some() {
            return Err(format!(
                "Branch “{branch}” already exists in this repository."
            ));
        }
        let root = folder.cwd.join(relative);
        destination(
            &folder.cwd,
            &root,
            independent.is_none() && project.join(".git").is_file(),
        )?;
        let origin = match independent {
            Some(pin) => Origin::Independent(Box::new(Review::new(pin, &folder, &checked, &root)?)),
            None => Origin::Nested,
        };
        let (base, start) = base(
            project,
            parent.tree.base.as_deref(),
            checked.branch.as_deref(),
        )?;
        let target = Target {
            project: project.to_owned(),
            root,
            tree: Worktree {
                branch,
                base,
                start,
                subdir: PathBuf::new(),
                sparse: None,
                companions: Vec::new(),
                from_remote: false,
            },
        };
        Ok(Self {
            parent: parent.clone(),
            source,
            target,
            origin,
        })
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn create(&self, stop: &Stop) -> Result<(), String> {
        if self.origin != Origin::Nested {
            return Err("Choose a nested repository from this project.".into());
        }
        self.add(stop, || {
            let checked = Self::open(&self.parent, &self.target.root)?.check()?;
            if checked.branch() != Some(&self.target.tree.branch) {
                return Err("The new checkout changed branches. Refresh Repositories.".into());
            }
            Ok(())
        })
    }

    pub fn independent_review(&self) -> Option<&CompanionReview> {
        match &self.origin {
            Origin::Independent(review) => Some(review),
            _ => None,
        }
    }

    pub fn create_independent(&self, stop: &Stop) -> Result<Companion, String> {
        let Origin::Independent(review) = &self.origin else {
            return Err("Choose an independent repository first.".into());
        };
        self.add(stop, || review.created(&self.parent, &self.target))
    }

    fn add<T>(&self, stop: &Stop, verify: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        if stop.stopped() {
            return Err("Stopped.".into());
        }
        let Target {
            project,
            root,
            tree,
        } = &self.target;
        Workspace::from(&self.parent).check()?;
        if let Origin::Independent(review) = &self.origin {
            review.recheck(&self.parent)?;
        }
        self.source.check()?;
        let _outer = lock_now(&self.parent.root)?;
        let _repo = lock_now(project)?;
        let current = match self.origin {
            Origin::Independent(_) => Self::plan_independent(&self.parent, project)?,
            Origin::Nested => Self::plan(&self.parent, project)?,
            Origin::Existing => return Err("The checkout already exists.".into()),
        };
        if &current != self {
            return Err(
                "The repository, branch or base commit changed. Refresh before adding it.".into(),
            );
        }
        let mut args = vec![OsStr::new("-c"), OsStr::new("submodule.recurse=false")];
        if matches!(self.origin, Origin::Independent(_)) {
            args.extend(["-c", "worktree.useRelativePaths=false"].map(OsStr::new));
        }
        args.extend([
            "worktree".as_ref(),
            "add".as_ref(),
            "--quiet".as_ref(),
            "--no-track".as_ref(),
            "-b".as_ref(),
            tree.branch.as_ref(),
            "--".as_ref(),
            root.as_os_str(),
            tree.start.as_ref(),
        ]);
        let mut command = saved(project, &args, None);
        without_filters(project, &mut command)?;
        if stop.stopped() {
            return Err("Stopped.".into());
        }
        let up = root.parent().ok_or("Missing worktree parent folder.")?;
        if !up.exists() {
            fs::create_dir(up)
                .map_err(|e| format!("Could not create the repository parent. {e}"))?;
        }
        destination(
            &Workspace::from(&self.parent).path(),
            root,
            self.origin == Origin::Nested && project.join(".git").is_file(),
        )?;
        let output = stoppable(&mut command, "Git", Duration::from_secs(600), stop)?;
        succeeded(output, &args)?;
        verify()
    }

    /// The source comes from the project layout or a saved attachment.
    /// Never infer a source from a gitfile in the working tree.
    pub fn open(parent: &Target, path: &Path) -> Result<Workspace, String> {
        let Self { source, target, .. } = Self::existing(parent, path)?;
        Ok(Workspace::Repository(
            RepositoryScope::nested(parent, source, target)?.into(),
        ))
    }

    pub(in crate::git) fn existing(parent: &Target, path: &Path) -> Result<Self, String> {
        let outer = Workspace::from(parent);
        let root = outer.path();
        let relative = relative(path, &root)?;
        if path.canonicalize().as_deref().ok() != Some(path)
            || !path
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 1 << 20)
            || outer.check()?.into_path() != root
        {
            return Err("Choose a linked checkout inside this thread.".into());
        }
        let source = match parent.companion_at(path)? {
            Some(pin) => pin.project().to_owned(),
            None => parent.project.join(relative),
        };
        let scope = Workspace::repository(&source)?;
        let target = linked_target(&source, path, None)?;
        if target.root != path || !target.tree.subdir.as_os_str().is_empty() {
            return Err("This checkout belongs to another repository.".into());
        }
        Ok(Self {
            parent: parent.clone(),
            source: scope,
            target,
            origin: Origin::Existing,
        })
    }
}
