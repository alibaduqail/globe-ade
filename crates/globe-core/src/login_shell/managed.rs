//! Private macOS CLI installations. Existing commands on PATH always win.
//! A release is staged and checked before the active symlink is replaced.
mod releases;
#[cfg(test)]
mod tests;

use crate::policy::{self, Driver};
use releases::Release;
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

type Result<T> = std::result::Result<T, &'static str>;
const WRITE: &str =
    "Globe couldn’t save the private CLI. Check available disk space and permissions.";
const CHANGED: &str = "The installation changed. Refresh and review the current version.";
const UNSAFE: &str = "Choose a private installation folder outside projects and symbolic links.";
const CANCELLED: &str = "Installation cancelled.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cli {
    Claude,
    Codex,
    Antigravity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Missing,
    External,
    Managed {
        version: String,
        previous: Option<String>,
    },
}

impl Cli {
    pub fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
        }
    }

    pub fn supported() -> bool {
        cfg!(all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))
    }

    /// A saved ACP agent keeps its identity across private CLI updates.
    pub fn owns(self, executable: &Path) -> bool {
        self.store()
            .is_ok_and(|store| store.program() == executable && store.version("active").is_some())
    }

    fn store(self) -> Result<Store> {
        if !Self::supported() {
            return Err("Private provider installs require macOS on Apple Silicon or Intel.");
        }
        let home = std::env::home_dir().ok_or(WRITE)?;
        let store = Store::new(&home, self);
        if super::read(|_, projects| projects.iter().any(|p| store.root.starts_with(p))) {
            return Err(UNSAFE);
        }
        Ok(store)
    }

    /// Local only. No update checks, installs or subprocesses.
    pub fn source(self) -> Result<Source> {
        let driver = match self {
            Self::Claude => Driver::ClaudeAgent,
            Self::Codex => Driver::Codex,
            Self::Antigravity => Driver::Antigravity,
        };
        policy::current()
            .may_install(driver)
            .map_err(|_| "Managed policy prevents changes to this CLI installation.")?;
        super::wait();
        let store = self.store()?;
        match super::find(self.command()) {
            Some(path) if path == store.program() => Ok(Source::Managed {
                version: store.version("active").ok_or(CHANGED)?,
                previous: store.version("previous"),
            }),
            Some(_) => Ok(Source::External),
            None => Ok(Source::Missing),
        }
    }

    pub fn install(self, expected: &Source, cancel: &AtomicBool) -> Result<Source> {
        if matches!(expected, Source::External) || self.source()? != *expected {
            return Err(CHANGED);
        }
        let release = releases::latest(self, cancel)?;
        if self.source()? != *expected {
            return Err(CHANGED);
        }
        let store = self.store()?;
        store.install(&release, cancel, |path| {
            releases::download(&release, path, cancel)
        })?;
        self.source()
    }

    pub fn rollback(self, expected: &Source) -> Result<Source> {
        if !matches!(
            expected,
            Source::Managed {
                previous: Some(_),
                ..
            }
        ) || self.source()? != *expected
        {
            return Err(CHANGED);
        }
        self.store()?.rollback()?;
        self.source()
    }
}

struct Store {
    home: PathBuf,
    root: PathBuf,
    cli: Cli,
}

struct InstallLock(File);

impl Drop for InstallLock {
    fn drop(&mut self) {
        // A concurrent fork temporarily inherits the descriptor until exec.
        let _ = self.0.unlock();
    }
}

impl Store {
    fn new(home: &Path, cli: Cli) -> Self {
        Self {
            home: home.to_owned(),
            root: home
                .join(".local/share/globe-ade/providers")
                .join(cli.command()),
            cli,
        }
    }

    fn program(&self) -> PathBuf {
        self.root.join("active/bin").join(self.cli.command())
    }

    fn version(&self, link: &str) -> Option<String> {
        let target = fs::read_link(self.root.join(link)).ok()?;
        let version = target.to_str()?;
        releases::version(version)?;
        let release = self.root.join(version);
        let bin = release.join("bin");
        let executable = bin.join(self.cli.command());
        let valid = [release, bin]
            .into_iter()
            .all(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
            && executable
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0 && m.permissions().mode() & 0o111 != 0);
        valid.then(|| version.to_owned())
    }

    fn prepare(&self, create: bool) -> Result<()> {
        let mut path = self.home.clone();
        for part in self.root.strip_prefix(&self.home).map_err(|_| UNSAFE)? {
            path.push(part);
            if create {
                match fs::DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    _ => return Err(WRITE),
                }
            }
            if !path.symlink_metadata().is_ok_and(|m| {
                m.is_dir() && (path != self.root || m.permissions().mode() & 0o022 == 0)
            }) {
                return Err(UNSAFE);
            }
        }
        Ok(())
    }

    fn lock(&self) -> Result<InstallLock> {
        self.prepare(true)?;
        let folder = File::open(&self.root).map_err(|_| WRITE)?;
        folder
            .try_lock()
            .map_err(|_| "This CLI is already being updated. Try again when it finishes.")?;
        Ok(InstallLock(folder))
    }

    fn link(&self, version: &str, name: &str) -> Result<()> {
        let target = self.root.join(name);
        if target.symlink_metadata().is_ok_and(|m| !m.is_symlink()) {
            return Err(UNSAFE);
        }
        let stage = tempfile::tempdir_in(&self.root).map_err(|_| WRITE)?;
        let pending = stage.path().join("pending");
        symlink(version, &pending).map_err(|_| WRITE)?;
        fs::rename(pending, target).map_err(|_| WRITE)
    }

    fn activate(&self, version: &str, current: Option<&str>) -> Result<()> {
        if let Some(old) = current {
            self.link(old, "previous")?;
        }
        self.link(version, "active")
    }

    fn rollback(&self) -> Result<()> {
        let _lock = self.lock()?;
        let current = self.version("active").ok_or(CHANGED)?;
        let previous = self
            .version("previous")
            .filter(|v| *v != current)
            .ok_or(CHANGED)?;
        self.activate(&previous, Some(&current))
    }

    fn install(
        &self,
        info: &Release,
        cancel: &AtomicBool,
        get: impl FnOnce(&tempfile::NamedTempFile) -> Result<()>,
    ) -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        let _lock = self.lock()?;
        let current = self.version("active");
        let version = releases::version(&info.version).ok_or(CHANGED)?;
        if let Some(before) = &current {
            if before == &info.version {
                return Ok(());
            }
            if releases::version(before).is_some_and(|v| v > version) {
                return Err("A newer version is already installed.");
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        if self.version("previous").as_deref() == Some(&info.version) {
            return self.activate(&info.version, current.as_deref());
        }
        let stage = tempfile::Builder::new()
            .prefix(".staging")
            .tempdir_in(&self.root)
            .map_err(|_| WRITE)?;
        let payload = tempfile::NamedTempFile::new_in(&self.root).map_err(|_| WRITE)?;
        get(&payload)?;
        info.stage(self.cli, payload.path(), stage.path(), cancel)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        let release = self.root.join(&info.version);
        if release.symlink_metadata().is_ok() {
            return Err(CHANGED);
        }
        fs::rename(stage.path(), &release).map_err(|_| WRITE)?;
        if let Err(error) = self.activate(&info.version, current.as_deref()) {
            let _ = fs::remove_dir_all(&release);
            return Err(error);
        }
        Ok(())
    }
}

pub(super) fn fallback(home: &Path, name: &str, projects: &[PathBuf]) -> Option<PathBuf> {
    let cli = match name {
        "claude" => Cli::Claude,
        "codex" => Cli::Codex,
        "agy" => Cli::Antigravity,
        _ => return None,
    };
    let store = Store::new(home, cli);
    store.prepare(false).ok()?;
    let path = store.program();
    let real = store
        .root
        .join(store.version("active")?)
        .join("bin")
        .join(name);
    if projects
        .iter()
        .any(|p| path.starts_with(p) || real.starts_with(p))
    {
        return None;
    }
    Some(path)
}
