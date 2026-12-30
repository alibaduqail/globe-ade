use super::{Checkout, HANDOFF_CHANGED, RemoteHandoff, Target, commit_id};
use crate::{
    git::{command::succeeded, repositories::inspect},
    workspace_files::{open_physical_root, open_relative},
};
use rustix::fs::{Mode, OFlags, mkdirat, openat};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};

const INVALID: &str = "Choose 1 to 16 distinct, non-overlapping repository directories. Use literal relative paths without patterns, links or parent components.";
const MISSING: &str = "Choose existing directories with tracked files at the reviewed commit. Links, submodules and ambiguous path casing are unsupported.";
const CONFIG: &str = "Sparse handoff requires a full project checkout with extensions.worktreeConfig already enabled locally and no inherited per-worktree settings or patterns. Globe will not change the project configuration.";
const CHANGED: &str = "The sparse checkout no longer matches the reviewed directories.";
const SETTINGS: &[u8] =
    b"[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = false\n[index]\n\tsparse = false\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub struct SparseCheckout(Vec<String>);

impl TryFrom<Vec<String>> for SparseCheckout {
    type Error = &'static str;

    fn try_from(mut paths: Vec<String>) -> Result<Self, Self::Error> {
        if !(1..=16).contains(&paths.len()) {
            return Err(INVALID);
        }
        for (i, path) in paths.iter().enumerate() {
            if path.len() > 256
                || path.split('/').any(|part| {
                    part.is_empty()
                        || matches!(part, "." | "..")
                        || part.eq_ignore_ascii_case(".git")
                        || part.starts_with('-')
                        || part.ends_with('.')
                        || part.trim() != part
                        || !part
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_. ".contains(&c))
                })
            {
                return Err(INVALID);
            }
            let lower = path.to_ascii_lowercase();
            if paths[..i].iter().any(|other| {
                let other = other.to_ascii_lowercase();
                Path::new(&lower).starts_with(&other) || Path::new(&other).starts_with(&lower)
            }) {
                return Err(INVALID);
            }
        }
        paths.sort();
        Ok(Self(paths))
    }
}

impl SparseCheckout {
    pub fn directories(&self) -> &[String] {
        &self.0
    }

    pub fn review(
        &self,
        project: &Path,
        start: &str,
        remote: Option<&RemoteHandoff>,
    ) -> Result<(), String> {
        Self::check_project(project)?;
        let objects = remote
            .and_then(|r| r.stage.as_ref())
            .map_or(project, |stage| stage.path());
        self.check_tree(objects, start)
    }

    pub(super) fn check_project(project: &Path) -> Result<(), String> {
        // 'git sparse-checkout set' can silently migrate the shared configuration.
        // Never enable the extension or inherit another checkout's private files.
        let admin = project.join(".git");
        let args = [
            "config",
            "--local",
            "--no-includes",
            "--type=bool",
            "--get",
            "extensions.worktreeConfig",
        ]
        .map(OsStr::new);
        let extension = inspect(project, &args)?;
        if !extension.status.success()
            || extension.stdout != b"true\n"
            || ["config.worktree", "info/sparse-checkout"]
                .iter()
                .any(|file| {
                    !admin
                        .join(file)
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                })
        {
            return Err(CONFIG.into());
        }
        match admin.join("worktrees").symlink_metadata() {
            Ok(info) if info.is_dir() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(CONFIG.into()),
        }
        let sparse = inspect(
            project,
            &["config", "--type=bool", "--get", "core.sparseCheckout"].map(OsStr::new),
        )?;
        if !(sparse.status.code() == Some(1)
            || sparse.status.success() && sparse.stdout == b"false\n")
        {
            return Err(CONFIG.into());
        }
        Ok(())
    }

    pub(super) fn check_tree(&self, objects: &Path, start: &str) -> Result<(), String> {
        let args = ["ls-tree", "-r", "-z", "--full-tree", commit_id(start)?].map(OsStr::new);
        let entries = succeeded(inspect(objects, &args)?, &args)?;
        let mut found = vec![false; self.0.len()];
        for entry in entries.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let mut fields = entry.splitn(2, |b| *b == b'\t');
            let header = fields.next().ok_or(MISSING)?;
            let name = fields.next().ok_or(MISSING)?;
            for (dir, seen) in self.0.iter().zip(&mut found) {
                if name.get(dir.len()) == Some(&b'/')
                    && name[..dir.len()].eq_ignore_ascii_case(dir.as_bytes())
                {
                    if !name.starts_with(dir.as_bytes())
                        || !(header.starts_with(b"100644 blob ")
                            || header.starts_with(b"100755 blob "))
                    {
                        return Err(MISSING.into());
                    }
                    *seen = true;
                    break;
                }
            }
        }
        if found.contains(&false) {
            return Err(MISSING.into());
        }
        Ok(())
    }

    fn patterns(&self) -> String {
        self.0.iter().map(|dir| format!("/{dir}/\n")).collect()
    }

    pub(super) fn populate(&self, target: &Target) -> Result<(), String> {
        let root = &target.root;
        let checkout = Checkout::open(root)?;
        if !checkout.linked_at(root, &target.project.join(".git"))?
            || checkout.head.as_ref() != Some(&target.tree.start)
            || checkout.branch.as_ref() != Some(&target.tree.branch)
        {
            return Err(HANDOFF_CHANGED.into());
        }
        let write = || -> io::Result<()> {
            let admin = open_physical_root(&checkout.git_dir)?;
            match mkdirat(&admin, "info", Mode::RWXU) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            let info = open_physical_root(&checkout.git_dir.join("info"))?;
            write_new(&info, "sparse-checkout", self.patterns().as_bytes())?;
            write_new(&admin, "config.worktree", SETTINGS)
        };
        write().map_err(|_| "Cannot install sparse checkout settings in the fresh worktree.")?;
        self.verify(&checkout)?;
        let args = [
            "read-tree",
            "-m",
            "-u",
            "--no-recurse-submodules",
            &target.tree.start,
        ]
        .map(OsStr::new);
        succeeded(inspect(root, &args)?, &args)?;
        Ok(())
    }

    pub(super) fn verify(&self, checkout: &Checkout) -> Result<(), String> {
        let admin = open_physical_root(&checkout.git_dir).map_err(|_| CHANGED)?;
        let exact = |name: &str, expected: &[u8]| -> io::Result<bool> {
            let file = open_relative(&admin, Path::new(name))?;
            let mut bytes = Vec::new();
            if file.metadata()?.nlink() != 1 {
                return Ok(false);
            }
            file.take(expected.len() as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes == expected)
        };
        if !exact("config.worktree", SETTINGS).unwrap_or(false)
            || !exact("info/sparse-checkout", self.patterns().as_bytes()).unwrap_or(false)
        {
            return Err(CHANGED.into());
        }
        let args = ["config", "--type=bool", "--get", "core.sparseCheckout"].map(OsStr::new);
        let enabled = inspect(&checkout.root, &args)?;
        if !enabled.status.success() || enabled.stdout != b"true\n" {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(super) fn verify_index(&self, root: &Path) -> Result<(), String> {
        let args = ["ls-files", "-v", "-z"].map(OsStr::new);
        let files = succeeded(inspect(root, &args)?, &args)?;
        for entry in files.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let name = entry.get(2..).ok_or(CHANGED)?;
            let selected = self
                .0
                .iter()
                .any(|dir| name.starts_with(dir.as_bytes()) && name.get(dir.len()) == Some(&b'/'));
            let path = root.join(OsStr::from_bytes(name));
            let correct = if selected {
                entry.starts_with(b"H ") && path.symlink_metadata().is_ok_and(|m| m.is_file())
            } else {
                entry.starts_with(b"S ")
                    && path
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            };
            if !correct {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }
}

fn write_new(dir: &File, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::from(openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?);
    file.write_all(bytes)?;
    file.sync_all()?;
    dir.sync_all()
}
