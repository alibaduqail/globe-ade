use super::{CheckoutIdentity, RepositoryScope, commit_id};
use crate::{
    git::{
        CloneSource,
        clone::Access,
        command::{bounded, saved},
    },
    process::{Leftovers, Limit, capture},
    readable::visible,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr, fs::Permissions, io::Write, os::unix::fs::PermissionsExt, path::Path,
    process::Stdio, time::Duration,
};

const MISSING: &str = "Choose a fetched remote branch. Fetch it in the project first if needed.";
const FAILED: &str =
    "Globe could not fetch the selected branch. Check that it exists and allows anonymous access.";
const UNSUPPORTED: &str =
    "Choose a remote with one credential-free HTTPS address or an absolute local path.";
const CHANGED: &str =
    "The remote, base branch or fetched commit changed. Review the handoff again.";

pub struct RemoteHandoff {
    pub source: RemoteBranch,
    pub(super) commit: String,
    pub(super) stage: Option<tempfile::TempDir>,
}

#[derive(PartialEq)]
pub struct RemoteBranch {
    pub base: String,
    pub reference: String,
    pub(super) local_tip: Option<String>,
    remote_identity: [u8; 32],
    repository: (u64, u64),
    tracking: Option<String>,
    head: String,
    urls: String,
}

impl CheckoutIdentity {
    pub fn remote_handoff(
        &self,
        branch: &str,
        requested: Option<&str>,
    ) -> Result<RemoteHandoff, String> {
        let source = self.handoff_branch(branch, requested)?;
        Ok(RemoteHandoff {
            commit: source.tracking.clone().ok_or(MISSING)?,
            source,
            stage: None,
        })
    }

    pub fn handoff_branch(
        &self,
        branch: &str,
        requested: Option<&str>,
    ) -> Result<RemoteBranch, String> {
        if !self.checkout.subdir.as_os_str().is_empty() || self.checkout.head.is_none() {
            return Err("Choose a Git repository root with an existing commit.".into());
        }
        let base = self.handoff_base(branch, requested)?;
        if base.starts_with("refs/") || visible(branch) != branch || visible(base) != base {
            return Err(MISSING.into());
        }
        if branch.eq_ignore_ascii_case(base) {
            return Err("Choose a new branch name different from the remote base.".into());
        }
        let tracking = RemoteBranch::read(&self.checkout.root, base)?;
        if tracking.repository != self.directory {
            return Err(CHANGED.into());
        }
        Ok(tracking)
    }
}

// Reading an object type can otherwise fetch missing objects in a partial clone.
fn read(project: &Path, args: &[&str]) -> Result<String, String> {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    let mut command = saved(project, &args, None);
    let output = bounded(&mut command, "Git", Duration::from_secs(10)).map_err(|_| MISSING)?;
    if !output.status.success() {
        return Err(MISSING.into());
    }
    String::from_utf8(output.stdout).map_err(|_| MISSING.into())
}

impl RemoteBranch {
    fn read(project: &Path, base: &str) -> Result<Self, String> {
        let repository = RepositoryScope::identity(&project.join(".git"))?;
        let remotes = read(project, &["remote"])?;
        let configured = |name: &str| remotes.lines().any(|remote| remote == name);
        let local = format!("refs/heads/{base}");
        let info = read(
            project,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(upstream:remotename)%00%(upstream:remoteref)%00",
                &local,
            ],
        )?;
        // Git also lists descendants, and upstream configuration can contain newlines.
        let entry = info.split_terminator("\0\n").find_map(|row| {
            let mut fields = row.split('\0');
            (fields.next()? == local).then_some((fields.next()?, fields.next()?, fields.next()?))
        });
        let (remote, branch) = match entry {
            Some((_, name, upstream)) if configured(name) => {
                (name, upstream.strip_prefix("refs/heads/").ok_or(MISSING)?)
            }
            Some(_) => ("origin", base),
            None => base
                .rmatch_indices('/')
                .map(|(i, _)| (&base[..i], &base[i + 1..]))
                .find(|(name, _)| configured(name))
                .unwrap_or(("origin", base)),
        };
        if !configured(remote)
            || remote.starts_with('-')
            || branch == "HEAD"
            || branch.starts_with('-')
        {
            return Err(MISSING.into());
        }
        let reference = format!("refs/remotes/{remote}/{branch}");
        if reference.len() > 2048
            || reference.chars().any(char::is_control)
            || visible(&reference) != reference
            || read(project, &["check-ref-format", &reference]).is_err()
        {
            return Err(MISSING.into());
        }
        let tip = read(
            project,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(objecttype)%00%(symref)%00%(objectname)",
                &reference,
            ],
        )?;
        let tracking = if tip.is_empty() {
            None
        } else {
            Some(parse_commit(&tip, &reference)?.to_owned())
        };
        // Bind retries to this remote without writing its URL or credentials to the marker.
        let urls = read(project, &["remote", "get-url", "--all", "--", remote])?;
        if urls.trim().is_empty() {
            return Err(MISSING.into());
        }
        Ok(Self {
            base: base.to_owned(),
            reference,
            tracking,
            head: format!("refs/heads/{branch}"),
            local_tip: entry.map(|(tip, _, _)| tip.to_owned()),
            remote_identity: Sha256::new()
                .chain_update(remote.as_bytes())
                .chain_update([0])
                .chain_update(urls.as_bytes())
                .finalize()
                .into(),
            repository,
            urls,
        })
    }

    pub(super) fn recheck(&self, project: &Path) -> Result<(), String> {
        if Self::read(project, &self.base).as_ref() != Ok(self) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

fn parse_commit<'a>(tip: &'a str, reference: &str) -> Result<&'a str, String> {
    tip.strip_prefix(&format!("{reference}\0commit\0\0"))
        .and_then(|s| s.strip_suffix('\n'))
        .and_then(|s| commit_id(s).ok())
        .ok_or_else(|| MISSING.into())
}

const SELECTED: &str = "refs/heads/globe-selected";
const MAX_PACK: u64 = 256 << 20;

fn within_budget(stage: &Path) -> bool {
    let Ok(entries) = stage.join("objects/pack").read_dir() else {
        return false;
    };
    let mut bytes = 0u64;
    for (i, entry) in entries.enumerate() {
        let info = match entry.and_then(|e| e.metadata()) {
            Ok(info) => info,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return false,
        };
        bytes = bytes.saturating_add(info.len());
        if i >= 16 || bytes > MAX_PACK {
            return false;
        }
    }
    true
}

// A configured URL can itself be a remote name in the project. Run the
// transport outside that repository, without URL rewrites or credentials.
fn isolated(
    dir: &Path,
    stage: &Path,
    protocol: &str,
    args: &[&str],
    cancelled: &impl Fn() -> bool,
) -> Result<String, String> {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    let mut cmd = saved(dir, &args, None);
    Access::Anonymous.isolate(&mut cmd, stage, protocol);
    cmd.env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let result = capture(
        &mut cmd,
        Duration::from_secs(30),
        Limit::Complete(64 << 10),
        Leftovers::Stop,
        |_| cancelled(),
    )
    .map_err(|_| FAILED)?;
    if !result.status.success() {
        return Err(FAILED.into());
    }
    String::from_utf8(result.stdout).map_err(|_| FAILED.into())
}

impl RemoteBranch {
    pub fn short_reference(&self) -> &str {
        self.reference
            .strip_prefix("refs/remotes/")
            .unwrap_or(&self.reference)
    }

    pub fn destination(&self) -> Result<&str, String> {
        let address = self.urls.strip_suffix('\n').ok_or(UNSUPPORTED)?;
        if address.len() > 2048
            || address.trim() != address
            || visible(address) != address
            || !(address.starts_with("https://") || address.starts_with('/'))
            || CloneSource::parse(address).is_err()
        {
            return Err(UNSUPPORTED.into());
        }
        Ok(address)
    }

    fn transport(
        &self,
        stage: &Path,
        args: &[&str],
        cancelled: &impl Fn() -> bool,
    ) -> Result<String, String> {
        let protocol = if self.destination()?.starts_with('/') {
            "file"
        } else {
            "https"
        };
        isolated(stage, stage, protocol, args, cancelled)
    }

    pub fn fetch(
        self,
        project: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<RemoteHandoff, String> {
        self.recheck(project)?;
        let address = self.destination()?;
        let format = match read(project, &["rev-parse", "--show-object-format"])?.as_str() {
            "sha1\n" => "--object-format=sha1",
            "sha256\n" => "--object-format=sha256",
            _ => return Err(FAILED.into()),
        };
        let stage = tempfile::Builder::new()
            .permissions(Permissions::from_mode(crate::git::OWNER_ONLY))
            .tempdir()
            .map_err(|_| FAILED)?;
        let dir = stage.path();
        isolated(
            dir,
            dir,
            "",
            &["init", "--quiet", "--bare", "--template=", format],
            &cancelled,
        )?;
        let objects = project.join(".git/objects");
        let objects = objects
            .to_str()
            .filter(|s| !s.contains(['\r', '\n']))
            .ok_or(FAILED)?;
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| FAILED)?;
        writeln!(file, "{objects}").map_err(|_| FAILED)?;
        file.persist_noclobber(dir.join("objects/info/alternates"))
            .map_err(|_| FAILED)?;
        self.transport(
            dir,
            &[
                "-c",
                "fetch.fsckObjects=true",
                "-c",
                "fetch.unpackLimit=1",
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
                "--no-write-fetch-head",
                "--",
                address,
                &format!("{}:{SELECTED}", self.head),
            ],
            &|| cancelled() || !within_budget(dir),
        )?;
        if !within_budget(dir) || dir.join("shallow").try_exists().map_err(|_| FAILED)? {
            return Err(FAILED.into());
        }
        let tip = isolated(
            dir,
            dir,
            "",
            &[
                "for-each-ref",
                "--format=%(refname)%00%(objecttype)%00%(symref)%00%(objectname)",
                SELECTED,
            ],
            &cancelled,
        )?;
        let commit = parse_commit(&tip, SELECTED).map_err(|_| FAILED)?.to_owned();
        self.recheck(project)?;
        Ok(RemoteHandoff {
            commit,
            stage: Some(stage),
            source: self,
        })
    }
}

impl RemoteHandoff {
    pub fn commit(&self) -> &str {
        &self.commit
    }

    // Preserve the cached handoff marker and keep transport addresses and
    // scratch paths out of the durable claim, including on a fresh retry.
    pub(super) fn marker(&self) -> serde_json::Value {
        let mut marker = serde_json::json!({
            "base":self.source.base, "reference":self.source.reference,
            "commit":self.commit, "local_tip":self.source.local_tip,
            "remote_identity":self.source.remote_identity,
        });
        if self.stage.is_some() {
            marker["fetched"] = serde_json::json!({"previous":self.source.tracking});
        }
        marker
    }

    pub fn check_remote_tip(
        &self,
        project: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), String> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        self.source.recheck(project)?;
        let dir = stage.path();
        let address = self.source.destination()?;
        let head = &self.source.head;
        let advertised = self.source.transport(
            dir,
            &["ls-remote", "--refs", "--exit-code", "--", address, head],
            &cancelled,
        )?;
        if advertised != format!("{}\t{head}\n", self.commit) {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub fn import_fetched(
        &self,
        project: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), String> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        self.source.recheck(project)?;
        let dir = stage.path();
        // fetch-pack imports objects only. The project's refspecs, tracking
        // refs, HEAD and FETCH_HEAD do not participate in this transfer.
        isolated(
            project,
            dir,
            "file",
            &[
                "fetch-pack",
                "--no-progress",
                dir.to_str().ok_or(FAILED)?,
                SELECTED,
            ],
            &cancelled,
        )?;
        if read(project, &["cat-file", "-t", &self.commit])? != "commit\n" {
            return Err(FAILED.into());
        }
        Ok(())
    }
}
