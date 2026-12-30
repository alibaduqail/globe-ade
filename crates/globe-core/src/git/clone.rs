//! A user-supplied Git source. Keep the address out of diagnostics.
use super::{Checked, Stop, Workspace, command, installed, worktree::Checkout};
use std::{ffi::OsStr, fs, path::Path, process::Command};

const INVALID: &str = "Enter an HTTPS or SSH Git address, or the full path to a local repository.";
const CREDENTIALS: &str = "Remove credentials and query parameters. Sign in with Git or SSH first.";
const FAILED: &str = "Git couldn’t clone the repository. Check the address and your Git access.";

// Deliberately no Debug. A pasted address can contain a credential.
pub struct CloneSource(String);

#[derive(Clone, Copy)]
pub(super) enum Access {
    Desktop,
    Anonymous,
}

impl Access {
    pub(super) fn isolate(self, cmd: &mut Command, staging: &Path, protocol: &str) {
        if matches!(self, Self::Anonymous) {
            // Approval covers one URL. Do not inherit a rewrite, proxy, .netrc,
            // credential helper or askpass program, or let Git follow a redirect.
            cmd.env_clear()
                .env("HOME", staging)
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_ATTR_NOSYSTEM", "1")
                .env("GIT_CEILING_DIRECTORIES", staging)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_ALLOW_PROTOCOL", protocol)
                .env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.followRedirects")
                .env("GIT_CONFIG_VALUE_0", "false");
        }
    }
}

impl CloneSource {
    pub fn parse(value: &str) -> Result<Self, String> {
        let value = value.trim();
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err(INVALID.into());
        }
        if value.starts_with('/') {
            if value.split('/').any(|part| part == "..") {
                return Err(INVALID.into());
            }
        } else {
            check_remote(value)?;
        }
        Ok(Self(value.to_owned()))
    }

    pub fn suggested_name(&self) -> &str {
        let last = self
            .0
            .trim_end_matches('/')
            .rsplit(['/', ':'])
            .next()
            .unwrap_or_default();
        last.strip_suffix(".git").unwrap_or(last)
    }

    /// Clone into a new checkout in the caller's private staging directory. Only
    /// the caller can publish it under the name the user chose.
    pub fn clone_into(&self, staging: &Path, stop: &Stop) -> Result<Checked, String> {
        self.clone_with(staging, stop, Access::Desktop)
    }

    pub(super) fn clone_with(
        &self,
        staging: &Path,
        stop: &Stop,
        access: Access,
    ) -> Result<Checked, String> {
        if stop.stopped() {
            return Err("Clone cancelled.".into());
        }
        if !installed() {
            return Err("Install Git to clone a repository.".into());
        }
        let source = Path::new(&self.0);
        let local = source.is_absolute();
        if local {
            // Git can silently try <path>.git when <path> is a plain folder.
            // Check exactly the requested checkout or bare repository first.
            let dot_git = source.join(".git");
            let marker = if dot_git.exists() {
                dot_git.as_path()
            } else {
                source
            };
            let args = [
                OsStr::new("rev-parse"),
                OsStr::new("--resolve-git-dir"),
                marker.as_os_str(),
            ];
            if !source.is_dir() || !command::run_long(staging, &args, stop)?.status.success() {
                return Err("Choose the full path to an existing Git repository.".into());
            }
        }
        let root = staging.join("checkout");
        fs::create_dir(&root).map_err(|_| "Couldn’t create a new checkout.")?;
        let checked = Workspace::Project(root).check().map_err(String::from)?;
        let root = checked.into_path();
        // Use Git's credential helpers for the transfer, but don't let remote
        // files select a locally installed filter during checkout.
        let args = [
            "clone",
            "--quiet",
            "--origin",
            "origin",
            "--no-hardlinks",
            "--no-recurse-submodules",
            "--template=",
            "--no-checkout",
            "--",
            &self.0,
            ".",
        ]
        .map(OsStr::new);
        let mut fetch = command::prepared(&root, &args, None, None);
        fetch.env(
            "GIT_ALLOW_PROTOCOL",
            if local { "file" } else { "https:ssh" },
        );
        if local {
            fetch
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
        }
        access.isolate(&mut fetch, staging, if local { "file" } else { "https" });
        let output = command::stoppable(&mut fetch, "Git", command::LONG, stop)?;
        if !output.status.success() {
            return Err(FAILED.into());
        }
        let checkout =
            Checkout::open(&root).map_err(|_| "Git couldn’t verify the new checkout.")?;
        if checkout.head().is_ok() {
            let args = ["read-tree", "-m", "-u", "HEAD"].map(OsStr::new);
            let mut write = command::prepared(&root, &args, None, None);
            write
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
            access.isolate(&mut write, staging, "");
            let output = command::stoppable(&mut write, "Git", command::LONG, stop)?;
            if !output.status.success() {
                return Err("Git couldn’t check out the repository files.".into());
            }
        }
        Workspace::Project(checkout.root)
            .check()
            .map_err(String::from)
    }
}

fn check_remote(value: &str) -> Result<(), String> {
    if value.contains(['?', '#'])
        || [
            "github_pat_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "glpat-",
            "x-access-token",
        ]
        .iter()
        .any(|marker| value.contains(marker))
    {
        return Err(CREDENTIALS.into());
    }
    let (authority, path, ssh) = if let Some(url) = value.strip_prefix("https://") {
        let (host, path) = url.split_once('/').ok_or(INVALID)?;
        (host, path, false)
    } else if let Some(url) = value.strip_prefix("ssh://") {
        let (host, path) = url.split_once('/').ok_or(INVALID)?;
        (host, path, true)
    } else {
        let (host, path) = value.split_once(':').ok_or(INVALID)?;
        if !host.contains('@') {
            return Err(INVALID.into());
        }
        (host, path.strip_prefix('/').unwrap_or(path), true)
    };
    let valid = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
    };
    let authority = if let Some((user, host)) = authority.split_once('@') {
        if !ssh || !valid(user) {
            return Err(CREDENTIALS.into());
        }
        host
    } else {
        authority
    };
    let host = if let Some((host, port)) = authority.split_once(':') {
        if port.parse::<u16>().unwrap_or_default() == 0 {
            return Err(INVALID.into());
        }
        host
    } else {
        authority
    };
    if !valid(host)
        || path.trim_end_matches('/').split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.starts_with('-')
                || !part
                    .replace("%20", " ")
                    .chars()
                    .all(|c| c.is_alphanumeric() || ".-_+~ ".contains(c))
        })
    {
        return Err(INVALID.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CloneSource, Stop};
    use crate::git::{discover, project::tests::run};
    use std::{ffi::OsStr, fs};

    #[test]
    fn clone_accepts_git_addresses_and_suggests_the_folder() {
        for (address, folder) in [
            ("https://host.example/team/site.git", "site"),
            ("https://host.example:8443/team/web/", "web"),
            ("git@host.example:team/hello.git", "hello"),
            ("git@internal:/srv/git/sample.git", "sample"),
            ("ssh://git@git.example:2222/team/草.git", "草"),
            ("ssh://host.example/group/a.b", "a.b"),
            ("/local/my project.git/", "my project"),
        ] {
            assert_eq!(
                CloneSource::parse(address).unwrap().suggested_name(),
                folder
            );
        }
    }

    #[test]
    fn clone_rejects_options_helpers_traversal_and_embedded_credentials() {
        for address in [
            "",
            "--upload-pack=anything",
            "ext::command",
            "file:///tmp/repo",
            "http://host/a",
            "git://host/repo",
            "../project",
            "/tmp/../project",
            "git@host:team/../secret",
            "ssh://-host/a",
            "git@-host:a",
            "ssh://host:0/name",
            "ssh://git:secret@host/name",
            "https://secret@host/repo",
            "https://host/repo?access_token=secret",
            "https://host/repo#secret",
            "https://host/%2e%2e/project",
            "https://host/org/ghp_secret",
            "git@host:glpat-secret/repo",
            "github_pat_secret@host:repo",
            "https://host/repo\nsecond",
            "/tmp/\0foo",
        ] {
            let Err(why) = CloneSource::parse(address) else {
                panic!("accepted {address}")
            };
            assert!(!why.contains("secret"));
        }
    }

    #[test]
    fn clone_keeps_the_committed_files_only_and_checks_the_new_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let source = root.join("草 ' build $(ignored)");
        fs::create_dir(&source).unwrap();
        run(&source, &["init", "--template=", "-b", "main"]);
        fs::write(source.join("file"), "committed").unwrap();
        run(&source, &["add", "file"]);
        run(
            &source,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "Initial",
            ],
        );
        fs::write(source.join("file"), "private draft").unwrap();
        let remote = CloneSource::parse(source.to_str().unwrap()).unwrap();
        let stop = Stop::default();
        let cloned = remote.clone_into(&root, &stop).unwrap().into_path();
        let repo = discover(&cloned).unwrap().unwrap();
        assert_eq!(repo.root, cloned);
        assert_eq!(repo.branch.as_deref(), Some("main"));
        assert!(!repo.dirty);
        assert_eq!(
            fs::read_to_string(cloned.join("file")).unwrap(),
            "committed"
        );
        assert_eq!(
            fs::read_to_string(source.join("file")).unwrap(),
            "private draft"
        );
        let origin =
            crate::git::command::text(&cloned, &["remote", "get-url", "origin"].map(OsStr::new))
                .unwrap();
        assert_eq!(origin, source.to_str().unwrap());
        assert!(remote.clone_into(&root, &stop).is_err());
        assert_eq!(
            fs::read_to_string(cloned.join("file")).unwrap(),
            "committed"
        );
    }

    #[test]
    fn clone_does_not_fall_back_to_a_different_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let plain = root.join("sample");
        fs::create_dir(&plain).unwrap();
        run(
            &root,
            &["init", "--template=", "-b", "main", "--bare", "sample.git"],
        );
        let source = CloneSource::parse(plain.to_str().unwrap()).unwrap();
        assert!(source.clone_into(&root, &Stop::default()).is_err());
        let bare = CloneSource::parse(root.join("sample.git").to_str().unwrap()).unwrap();
        let empty = bare
            .clone_into(&root, &Stop::default())
            .unwrap()
            .into_path();
        assert!(empty.join(".git/HEAD").is_file());
    }

    #[test]
    fn clone_cancellation_does_not_start_a_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let source = CloneSource::parse(dir.path().to_str().unwrap()).unwrap();
        let stop = Stop::default();
        stop.now();
        assert!(source.clone_into(dir.path(), &stop).is_err());
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
