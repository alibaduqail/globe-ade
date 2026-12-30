//! Stage on the destination disk. A later approval cannot adopt a new directory or its contents.
use super::{CloneSource, OWNER_ONLY, Stop, clone::Access};
use crate::{readable::visible, workspace_files::open_physical_root};
use rustix::fs::{RenameFlags, renameat, renameat_with};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

const INVALID: &str = "Choose an absolute path to a new or empty folder outside Globe’s profile.";
const CHANGED: &str = "The clone destination changed. Check the folder and request a new review.";
const FAILED: &str = "Globe couldn’t prepare the checkout. Check access to the destination folder.";

pub struct Destination {
    path: PathBuf,
    requested_parent: PathBuf,
    parent: PathBuf,
    directory: File,
    empty: Option<File>,
}

fn plain(value: &str) -> bool {
    value.len() <= 1024
        && value == value.trim()
        && !value.chars().any(char::is_control)
        && !value.contains(':')
        && visible(value) == value
        && !value
            .split('/')
            .any(|part| matches!(part, "." | "..") || part.eq_ignore_ascii_case(".git"))
}

fn same(left: &File, right: &File) -> io::Result<bool> {
    Ok(same_directory(&left.metadata()?, &right.metadata()?))
}

fn same_directory(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

struct Staging {
    temp: tempfile::TempDir,
    directory: File,
}

impl Staging {
    fn new(parent: &Path) -> io::Result<Self> {
        let mut temp = tempfile::Builder::new()
            .prefix(".globe-clone-")
            .permissions(fs::Permissions::from_mode(OWNER_ONLY))
            .tempdir_in(parent)?;
        temp.disable_cleanup(true);
        let directory = open_physical_root(temp.path())?;
        Ok(Self { temp, directory })
    }

    fn current(&self) -> bool {
        open_physical_root(self.temp.path())
            .and_then(|dir| same(&self.directory, &dir))
            .unwrap_or(false)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // TempDir removes by path. A moved parent can put unrelated files there.
        if self.current() {
            self.temp.disable_cleanup(false);
        }
    }
}

impl Destination {
    pub fn inspect(requested: &str, profile: &Path) -> Result<Self, String> {
        let request = Path::new(requested);
        if !request.is_absolute() || !plain(requested) {
            return Err(INVALID.into());
        }
        let mut parent = request.parent().ok_or(INVALID)?;
        while !parent.try_exists().map_err(|_| INVALID)? {
            parent = parent.parent().ok_or(INVALID)?;
        }
        let suffix = request.strip_prefix(parent).map_err(|_| INVALID)?;
        let requested_parent = parent.to_owned();
        let parent = parent.canonicalize().map_err(|_| INVALID)?;
        let path = parent.join(suffix);
        let profile = profile.canonicalize().map_err(|_| INVALID)?;
        if !path.to_str().is_some_and(plain)
            || path.starts_with(&profile)
            || profile.starts_with(&path)
        {
            return Err(INVALID.into());
        }
        let directory = open_physical_root(&parent).map_err(|_| INVALID)?;
        let first = suffix.iter().next().ok_or(INVALID)?;
        let empty = match parent.join(first).symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Ok(meta)
                if meta.is_dir()
                    && suffix == Path::new(first)
                    && meta.uid() == rustix::process::geteuid().as_raw()
                    && meta.mode() & OWNER_ONLY == OWNER_ONLY
                    && path.read_dir().map_err(|_| INVALID)?.next().is_none() =>
            {
                Some(open_physical_root(&path).map_err(|_| INVALID)?)
            }
            _ => return Err(INVALID.into()),
        };
        Ok(Self {
            path,
            requested_parent,
            parent,
            directory,
            empty,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn matches_root(&self, root: &Path) -> bool {
        if root == self.path {
            return true;
        }
        let Some(empty) = &self.empty else {
            return false;
        };
        // Follow aliases on the registered side only. The reviewed directory stays pinned.
        matches!((empty.metadata(), root.metadata()), (Ok(a), Ok(b)) if same_directory(&a, &b))
    }

    fn recheck(&self) -> io::Result<()> {
        let parent = open_physical_root(&self.parent)?;
        let target = self
            .path
            .strip_prefix(&self.parent)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let first = target.iter().next().ok_or(io::ErrorKind::InvalidInput)?;
        if self.requested_parent.canonicalize()? == self.parent
            && same(&self.directory, &parent)?
            && match &self.empty {
                Some(empty) => {
                    same(empty, &open_physical_root(&self.path)?)?
                        && self.path.read_dir()?.next().is_none()
                }
                None => self
                    .parent
                    .join(first)
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
            }
        {
            return Ok(());
        }
        Err(io::Error::other(CHANGED))
    }

    pub fn clone_if(
        &self,
        source: &CloneSource,
        stop: &Stop,
        mut current: impl FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        current()?;
        self.recheck().map_err(|_| CHANGED)?;
        let stage = Staging::new(&self.parent).map_err(|_| FAILED)?;
        self.recheck().map_err(|_| CHANGED)?;
        let checkout = source
            .clone_with(stage.temp.path(), stop, Access::Anonymous)?
            .into_path();
        if !stage.current() {
            return Err(CHANGED.into());
        }
        let relative = self.path.strip_prefix(&self.parent).map_err(|_| INVALID)?;
        let mut components = relative.components();
        let name = components.next().ok_or(INVALID)?.as_os_str();
        let mut publish = PathBuf::from("publish");
        publish.extend(components);
        if let Some(empty) = &self.empty {
            let mode = empty.metadata().map_err(|_| CHANGED)?.mode() & 0o777;
            fs::set_permissions(&checkout, fs::Permissions::from_mode(mode)).map_err(|_| FAILED)?;
        }
        let directories = stage.temp.path().join(publish.parent().ok_or(FAILED)?);
        fs::create_dir_all(directories).map_err(|_| FAILED)?;
        renameat_with(
            &stage.directory,
            checkout.file_name().ok_or(FAILED)?,
            &stage.directory,
            &publish,
            RenameFlags::NOREPLACE,
        )
        .map_err(|_| FAILED)?;
        current()?;
        if stop.stopped() {
            return Err("Clone cancelled.".into());
        }
        self.recheck().map_err(|_| CHANGED)?;
        // A directory rename can replace only an empty directory. Never
        // remove it first or fall back to copying over files one at a time.
        if self.empty.is_some() {
            renameat(&stage.directory, "publish", &self.directory, name)
        } else {
            renameat_with(
                &stage.directory,
                "publish",
                &self.directory,
                name,
                RenameFlags::NOREPLACE,
            )
        }
        .map_err(|_| CHANGED.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::project::tests::run;
    use std::os::unix::fs::symlink;

    #[test]
    fn publishes_only_committed_files_into_new_or_empty_destinations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("local source");
        let profile = root.join("profile");
        let empty = root.join("empty");
        for path in [&repo, &profile, &empty] {
            fs::create_dir(path).unwrap();
        }
        run(&repo, &["init", "--template=", "-b", "main"]);
        fs::write(repo.join("README"), "first version").unwrap();
        fs::write(
            repo.join("t3.json"),
            r#"{"scripts":[{"name":"setup","command":"touch ran","runOnWorktreeCreate":true}]}"#,
        )
        .unwrap();
        run(&repo, &["add", "."]);
        run(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "Start",
            ],
        );
        fs::write(repo.join("README"), "private edit").unwrap();
        let source = CloneSource::parse(repo.to_str().unwrap()).unwrap();
        for target in [root.join("new team/app repo"), empty] {
            let destination = Destination::inspect(target.to_str().unwrap(), &profile).unwrap();
            assert_eq!(destination.path(), target);
            destination
                .clone_if(&source, &Stop::default(), || Ok(()))
                .unwrap();
            assert_eq!(
                fs::read_to_string(target.join("README")).unwrap(),
                "first version"
            );
            assert!(target.join(".git/HEAD").is_file());
            assert!(!target.join("ran").exists());
            assert!(Destination::inspect(target.to_str().unwrap(), &profile).is_err());
        }
        assert_eq!(
            fs::read_to_string(repo.join("README")).unwrap(),
            "private edit"
        );
    }

    #[test]
    fn refuses_changed_ancestors_links_and_files_added_while_reviewing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let parent = root.join("parent");
        let profile = root.join("profile");
        let other = root.join("other");
        for path in [&profile, &parent, &other] {
            fs::create_dir(path).unwrap();
        }
        let inspect = |path: &Path| Destination::inspect(path.to_str().unwrap(), &profile);
        for path in [
            PathBuf::from("relative"),
            profile.join("clone"),
            parent.join(".git/hooks"),
            parent.join("../other"),
            parent.join("hidden\u{202e}txt"),
        ] {
            assert!(inspect(&path).is_err());
        }
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "--template=", "-b", "main"]);
        let source = CloneSource::parse(repo.to_str().unwrap()).unwrap();
        let target = parent.join("app");
        let alias = root.join("alias");
        symlink(&parent, &alias).unwrap();
        let through_alias = inspect(&alias.join("app")).unwrap();
        assert_eq!(through_alias.path(), target);
        fs::remove_file(&alias).unwrap();
        symlink(&other, &alias).unwrap();
        assert!(
            through_alias
                .clone_if(&source, &Stop::default(), || Ok(()))
                .is_err()
        );
        let missing = inspect(&target).unwrap();
        symlink(&other, &target).unwrap();
        assert!(inspect(&target).is_err());
        assert!(
            missing
                .clone_if(&source, &Stop::default(), || Ok(()))
                .is_err()
        );
        fs::remove_file(&target).unwrap();
        fs::create_dir(&target).unwrap();
        let replaced = inspect(&target).unwrap();
        fs::rename(&target, parent.join("old")).unwrap();
        fs::create_dir(&target).unwrap();
        assert!(
            replaced
                .clone_if(&source, &Stop::default(), || Ok(()))
                .is_err()
        );
        let empty = inspect(&target).unwrap();
        fs::write(target.join("keep"), "mine").unwrap();
        assert!(
            empty
                .clone_if(&source, &Stop::default(), || Ok(()))
                .is_err()
        );
        assert_eq!(fs::read_to_string(target.join("keep")).unwrap(), "mine");
        fs::rename(&parent, root.join("original")).unwrap();
        fs::create_dir(&parent).unwrap();
        assert!(
            missing
                .clone_if(&source, &Stop::default(), || Ok(()))
                .is_err()
        );
        assert!(parent.read_dir().unwrap().next().is_none());
        assert!(other.read_dir().unwrap().next().is_none());
    }

    #[test]
    fn cleanup_never_removes_a_replacement_after_the_parent_moves() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let parent = root.join("parent");
        let repo = root.join("repo");
        let profile = root.join("profile");
        for path in [&repo, &profile, &parent] {
            fs::create_dir(path).unwrap();
        }
        run(&repo, &["init", "--template=", "-b", "main"]);
        let source = CloneSource::parse(repo.to_str().unwrap()).unwrap();
        let dest = Destination::inspect(parent.join("clone").to_str().unwrap(), &profile).unwrap();
        let mut keep = None;
        let result = dest.clone_if(&source, &Stop::default(), || {
            if let Some(directory) = parent.read_dir().unwrap().next() {
                let path = directory.unwrap().path();
                fs::rename(&parent, root.join("old parent")).unwrap();
                fs::create_dir_all(&path).unwrap();
                fs::write(path.join("keep"), "mine").unwrap();
                keep = Some(path.join("keep"));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(keep.unwrap()).as_deref().ok(),
            Some("mine")
        );
    }

    #[test]
    fn a_revoked_review_or_new_arrival_during_git_leaves_no_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let profile = root.join("profile");
        let target = root.join("app");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&profile).unwrap();
        run(&repo, &["init", "--template=", "-b", "main"]);
        let source = CloneSource::parse(repo.to_str().unwrap()).unwrap();
        let dest = Destination::inspect(target.to_str().unwrap(), &profile).unwrap();
        for revoke in [true, false] {
            let mut entered = false;
            let result = dest.clone_if(&source, &Stop::default(), || {
                if entered {
                    if revoke {
                        return Err("Caller ended".into());
                    }
                    fs::create_dir(&target).unwrap();
                    fs::write(target.join("keep"), "mine").unwrap();
                }
                entered = true;
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(target.exists(), !revoke);
            assert!(!target.join(".git").exists());
        }
        assert_eq!(fs::read_to_string(target.join("keep")).unwrap(), "mine");
    }
}
