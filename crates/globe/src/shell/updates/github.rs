use super::{
    download,
    releases::{self, Archive, Check, Platform, REPOSITORY},
};
use globe_core::{
    login_shell,
    process::{self, Leftovers, Limit},
};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Public,
    GitHubCli,
}

pub(super) struct Client {
    source: Source,
    program: PathBuf,
}

enum Request<'a> {
    Releases,
    Asset(&'a Archive, &'a tempfile::NamedTempFile),
}

impl Source {
    pub(super) fn client(self) -> Result<Client, String> {
        let program = match self {
            Self::Public => PathBuf::from("/usr/bin/curl"),
            Self::GitHubCli => {
                login_shell::wait();
                login_shell::find("gh").ok_or("GitHub CLI is unavailable. Use an installed gh that already has access to this repository.")?
            }
        };
        Ok(Client {
            source: self,
            program,
        })
    }
}

impl Client {
    pub(super) fn check(
        &self,
        cancel: &AtomicBool,
        current: &str,
        platform: Platform,
    ) -> Result<Check, String> {
        let json = self.fetch(Request::Releases, cancel)?;
        releases::check(&json, current, platform)
    }

    pub(super) fn download(
        &self,
        archive: &Archive,
        folder: &Path,
        cancel: &AtomicBool,
    ) -> Result<PathBuf, String> {
        download::save(archive, folder, cancel, |file| {
            self.fetch(Request::Asset(archive, file), cancel).map(drop)
        })
    }

    fn fetch(&self, request: Request<'_>, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        let mut command = Command::new(&self.program);
        #[cfg(test)]
        command.env_clear();
        command
            .current_dir("/")
            .env("PWD", "/")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        let (suffix, accept, limit, timeout) = match request {
            Request::Releases => {
                command.stdout(Stdio::piped());
                (
                    "releases?per_page=100".to_owned(),
                    "application/vnd.github+json",
                    8 << 20,
                    25,
                )
            }
            Request::Asset(archive, file) => {
                command.stdout(
                    file.reopen()
                        .map_err(|_| "Cannot write the archive to Downloads.")?,
                );
                (
                    format!("releases/assets/{}", archive.id),
                    "application/octet-stream",
                    archive.size,
                    180,
                )
            }
        };
        // The release's URLs are never interpreted as commands or destinations.
        // The asset ID selects a fixed endpoint on this repository only.
        let path = format!("repos/{REPOSITORY}/{suffix}");
        let accept = format!("Accept: {accept}");
        match self.source {
            Source::Public => {
                command.args([
                    "--disable",
                    "--fail",
                    "--silent",
                    "--location",
                    "--max-redirs",
                    "4",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--connect-timeout",
                    "10",
                    "--max-filesize",
                    &limit.to_string(),
                    "--header",
                    &accept,
                    "--url",
                    &format!("https://api.github.com/{path}"),
                ]);
            }
            Source::GitHubCli => {
                command
                    .args([
                        "api",
                        "--hostname",
                        "github.com",
                        "--method",
                        "GET",
                        "--header",
                        &accept,
                        &path,
                    ])
                    .env("PATH", login_shell::agent_path())
                    .env("GH_PROMPT_DISABLED", "1")
                    .env("GH_NO_UPDATE_NOTIFIER", "1")
                    .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1")
                    .env_remove("GH_DEBUG")
                    .env_remove("GH_FORCE_TTY")
                    .env_remove("GH_REPO")
                    .env_remove("GH_HOST");
            }
        }
        let output = process::capture(
            &mut command,
            Duration::from_secs(timeout),
            Limit::Complete(8 << 20),
            Leftovers::Stop,
            |_| {
                cancel.load(Ordering::Relaxed)
                    || match request {
                        Request::Asset(_, file) => {
                            !file.as_file().metadata().is_ok_and(|m| m.len() <= limit)
                        }
                        Request::Releases => false,
                    }
            },
        );
        if cancel.load(Ordering::Relaxed) {
            return Err(download::CANCELLED.into());
        }
        // Network and gh diagnostics can include signed URLs or credentials.
        match output {
            Ok(output) if output.status.success() => Ok(output.stdout),
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut =>
                Err("GitHub did not respond in time. Check your connection and try again.".into()),
            _ if self.source == Source::GitHubCli =>
                Err("GitHub CLI could not read this release. Check your connection and repository access.".into()),
            _ if matches!(request, Request::Releases) =>
                Err("Public releases are unavailable. Check your connection or try GitHub CLI if you have private access.".into()),
            _ => Err("The archive transfer failed. Check available disk space or check for updates again.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_and_authenticated_fetches_only_use_the_fork_and_its_exact_asset_id() {
        for source in [Source::Public, Source::GitHubCli] {
            let dir = tempfile::tempdir().expect("test folder");
            let program = dir.path().join("stub");
            globe_testing::script(
                &program,
                r#"#!/bin/sh
set -eu
case "$1" in
--disable) base="https://api.github.com/repos" ;;
api) test "$2" = "--hostname" && test "$3" = "github.com" && test "$GH_PROMPT_DISABLED" = "1" || exit 5
     base="repos" ;;
*) exit 3 ;;
esac
case "$*" in
*"application/vnd.github+json"*"$base/alibaduqail/globe-ade/releases?per_page=100")
    printf '%s' '[{"tag_name":"v0.4.0","prerelease":false,"draft":false,"assets":[{"id":375,"name":"globe-0.4.0-macos-arm64.zip","state":"uploaded","size":3,"digest":"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","browser_download_url":"https://unexpected.invalid/archive"}]}]' ;;
*"application/octet-stream"*"$base/alibaduqail/globe-ade/releases/assets/375") printf abc ;;
*) exit 4 ;;
esac
"#,
            );
            let client = Client { source, program };
            let cancel = AtomicBool::new(false);
            let check = client
                .check(&cancel, "0.3.0", Platform::AppleSilicon)
                .expect("metadata");
            let Check::New {
                archive: Ok(archive),
                ..
            } = check
            else {
                panic!("missing download")
            };
            let path = client
                .download(&archive, dir.path(), &cancel)
                .expect("verified download");
            assert_eq!(std::fs::read(path).expect("archive"), b"abc");
        }
    }

    #[test]
    fn a_failed_credential_helper_cannot_expose_output_to_the_screen() {
        let dir = tempfile::tempdir().expect("test folder");
        let program = dir.path().join("stub");
        globe_testing::script(
            &program,
            "#!/bin/sh\necho private-url\necho private-token >&2\nexit 1\n",
        );
        let client = Client {
            source: Source::GitHubCli,
            program,
        };
        let message = client
            .check(&AtomicBool::new(false), "0.3.0", Platform::AppleSilicon)
            .expect_err("denied");
        assert!(message.contains("GitHub CLI"));
        assert!(!message.contains("private-"));
    }
}
