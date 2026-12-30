//! A team uses a dedicated private socket. Peers have no host, terminal or
//! provider capabilities, including when they are workspace administrators.
use crate::socket;
use globe_core::{
    collab::{Command, Progress, Room, Store, View},
    git::github,
};
use globe_engine::saved_file;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

mod server;
#[cfg(test)]
mod tests;

const OFFLINE: &str = "Can’t reach the team. Check that the host’s team window is open and your forwarding connection is active.";
const INVALID: &str = "Unexpected team response. Update both Globe desktops and reconnect.";
// A v1 host would silently ignore both send IDs and thread read scopes.
const VERSION: u8 = 2;
const REQUEST_LIMIT: usize = 6 << 20;
const REPLY_LIMIT: usize = 16 << 20;

fn failure(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Serialize, Deserialize)]
struct Profile {
    remote: Option<PathBuf>,
    token: String,
    lead: Option<PathBuf>,
    workers: BTreeMap<String, PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    version: u8,
    credential: String,
    request: Request,
}
#[derive(Serialize, Deserialize)]
enum Request {
    Redeem,
    Sync(Option<u64>),
    Change(Command),
    Download(u64),
    Track(u64),
}
#[derive(Serialize, Deserialize)]
enum Reply {
    Credential(String),
    View { change: Option<View>, runner: bool },
    Applied(Option<String>),
    File(String, String),
}

fn write_frame(stream: &mut UnixStream, body: &impl Serialize, max: usize) -> io::Result<()> {
    let bytes = serde_json::to_vec(body)?;
    if bytes.len() > max {
        return Err(io::Error::other("Team frame too large"));
    }
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&bytes)
}

fn read_frame<T: DeserializeOwned>(stream: &mut UnixStream, max: usize) -> io::Result<T> {
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let n = u32::from_be_bytes(size) as usize;
    if n > max {
        return Err(io::Error::other("Team frame too large"));
    }
    let mut bytes = vec![0; n];
    stream.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn private_folder(dir: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(failure)?;
    let meta = dir.symlink_metadata().map_err(failure)?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err("The team profile must be a private directory.".into());
    }
    Ok(())
}

fn connect(path: &Path, credential: &str, request: Request) -> Result<Reply, String> {
    let mut stream = UnixStream::connect(path).map_err(|_| OFFLINE)?;
    socket::same_user(&stream).map_err(failure)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(65)))
        .map_err(failure)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(failure)?;
    write_frame(
        &mut stream,
        &Envelope {
            version: VERSION,
            credential: credential.to_owned(),
            request,
        },
        REQUEST_LIMIT,
    )
    .map_err(|_| OFFLINE)?;
    read_frame::<Result<Reply, String>>(&mut stream, REPLY_LIMIT).map_err(|_| OFFLINE)?
}

/// A client is kept for the lifetime of a team window. No personal token or
/// invitation is part of a snapshot, link to a PR, or project file.
#[derive(Clone)]
pub struct Client {
    endpoint: PathBuf,
    profile: Arc<Profile>,
    host: Option<Arc<server::Listener>>,
}

const CONFIG: &str = "profile/membership.json";
fn save(dir: &Path, p: &Profile) -> Result<(), String> {
    let bytes = serde_json::to_vec(p).map_err(failure)?;
    if bytes.len() > 8192 {
        return Err("Use shorter paths or fewer project workers.".into());
    }
    let tmp = saved_file::prepare(dir, |w| w.write_all(&bytes)).map_err(failure)?;
    tmp.as_file().sync_all().map_err(failure)?;
    tmp.persist_noclobber(dir.join("membership.json"))
        .map_err(failure)?;
    Ok(())
}

impl Client {
    pub fn create(
        dir: &Path,
        project: &Path,
        name: &str,
        owner: &str,
        share_repo: bool,
        lead: bool,
    ) -> Result<Self, String> {
        private_folder(dir)?;
        let repo = if share_repo {
            Some(github::origin_name(project)?)
        } else {
            None
        };
        let lead = lead.then(|| server::lead_path(project, None)).transpose()?;
        if dir.join(CONFIG).try_exists().map_err(failure)? {
            return Err("This project already has a team.".into());
        }
        // Do not publish the database until its only owner credential is durable.
        let staging = tempfile::tempdir_in(dir).map_err(failure)?;
        let (_, token) = Store::create(&staging.path().join("data"), name, owner, repo)?;
        let workers = if lead.is_some() {
            server::workers(project)?
        } else {
            BTreeMap::new()
        };
        let profile = Profile {
            workers,
            remote: None,
            token,
            lead,
        };
        save(staging.path(), &profile)?;
        fs::rename(staging.path(), dir.join("profile")).map_err(failure)?;
        Self::host(dir, project, profile)
    }

    pub fn join(dir: &Path, endpoint: &Path, invitation: &str) -> Result<Self, String> {
        if !endpoint.is_absolute() || invitation.is_empty() || invitation.len() > 256 {
            return Err("Enter an absolute local socket path and an invitation.".into());
        }
        private_folder(dir)?;
        if dir.join(CONFIG).try_exists().map_err(failure)?
            || dir.join("profile/data").try_exists().map_err(failure)?
        {
            return Err("Disconnect this project’s existing team first.".into());
        }
        private_folder(&dir.join("profile"))?;
        let Reply::Credential(token) = connect(endpoint, invitation, Request::Redeem)? else {
            return Err(INVALID.into());
        };
        let profile = Profile {
            workers: BTreeMap::new(),
            remote: Some(endpoint.to_owned()),
            token,
            lead: None,
        };
        save(&dir.join("profile"), &profile)?;
        Ok(Self {
            endpoint: endpoint.to_owned(),
            profile: Arc::new(profile),
            host: None,
        })
    }

    pub fn resume(dir: &Path, project: &Path) -> Result<Option<Self>, String> {
        if !dir.join(CONFIG).try_exists().map_err(failure)? {
            return Ok(None);
        }
        private_folder(dir)?;
        let file = File::open(dir.join(CONFIG)).map_err(failure)?;
        let meta = file.metadata().map_err(failure)?;
        if !meta.is_file()
            || meta.len() > 8192
            || meta.mode() & 0o077 != 0
            || meta.uid() != rustix::process::geteuid().as_raw()
        {
            return Err("Check the permissions on your team membership file.".into());
        }
        let profile: Profile =
            serde_json::from_reader(file).map_err(|_| "Cannot read the team membership file.")?;
        if let Some(endpoint) = profile.remote.clone() {
            Ok(Some(Self {
                endpoint,
                profile: Arc::new(profile),
                host: None,
            }))
        } else {
            Self::host(dir, project, profile).map(Some)
        }
    }

    fn host(dir: &Path, project: &Path, profile: Profile) -> Result<Self, String> {
        let endpoint = socket::socket_path(dir).map_err(failure)?;
        let host = server::Listener::start(dir, project, &endpoint, &profile)?;
        Ok(Self {
            endpoint,
            profile: Arc::new(profile),
            host: Some(Arc::new(host)),
        })
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }
    pub fn hosting(&self) -> bool {
        self.host.is_some()
    }

    pub fn disconnect(&self, dir: &Path) -> Result<(), String> {
        if self.hosting() {
            return Err("Close the team window to stop hosting.".into());
        }
        let current: Profile =
            serde_json::from_reader(File::open(dir.join(CONFIG)).map_err(failure)?)
                .map_err(failure)?;
        if current.remote != self.profile.remote || current.token != self.profile.token {
            return Err("Membership changed. Reopen the team.".into());
        }
        fs::remove_file(dir.join(CONFIG)).map_err(failure)
    }

    fn rpc(&self, r: Request) -> Result<Reply, String> {
        connect(&self.endpoint, &self.profile.token, r)
    }

    pub fn sync(&self, since: Option<u64>) -> Result<(Option<View>, bool), String> {
        match self.rpc(Request::Sync(since))? {
            Reply::View { change, runner } => Ok((change, runner)),
            _ => Err(INVALID.into()),
        }
    }

    fn snapshot(&self) -> Result<View, String> {
        self.sync(None)?.0.ok_or_else(|| INVALID.to_owned())
    }
    pub fn fetch(&self, post: u64) -> Result<(String, String), String> {
        match self.rpc(Request::Download(post))? {
            Reply::File(name, data) => Ok((name, data)),
            _ => Err(INVALID.into()),
        }
    }
    pub fn send(&self, command: Command) -> Result<Option<String>, String> {
        match self.rpc(Request::Change(command))? {
            Reply::Applied(result) => Ok(result),
            _ => Err(INVALID.into()),
        }
    }
    pub fn track(&self, number: u64) -> Result<(), String> {
        match self.rpc(Request::Track(number))? {
            Reply::Applied(None) => Ok(()),
            _ => Err(INVALID.into()),
        }
    }

    /// Mutations run on the reviewing desktop with its own GitHub identity.
    /// A remote member can never borrow the host's write permissions.
    pub fn approve(
        &self,
        project: &Path,
        id: u64,
        repo: &str,
        number: u64,
        head: &str,
    ) -> Result<(), String> {
        let v = self.snapshot()?;
        if !v.admin()
            || v.repo.as_deref() != Some(repo)
            || !v.runs.iter().any(|r| {
                r.id == id && r.number == number && r.head == head && r.state == Progress::Waiting
            })
        {
            return Err("This request is no longer available. Refresh the PR.".into());
        }
        let pull = v
            .pulls
            .iter()
            .find(|p| p.number == number && p.head == head && p.can_rerun)
            .ok_or("These checks have changed. Refresh the PR.")?;
        self.send(Command::Decide {
            run: id,
            approve: true,
        })?;
        let result = github::team::rerun(project, repo, pull);
        let report = Command::Report {
            run: id,
            success: result.is_ok(),
        };
        self.send(report).map_err(
            |_| "Check GitHub before retrying. The team did not receive the submission status.",
        )?;
        result?;
        let _ = self.track(number);
        Ok(())
    }

    pub fn merge(
        &self,
        project: &Path,
        repo: &str,
        number: u64,
        head: &str,
        base: &str,
    ) -> Result<(), String> {
        let view = self.snapshot()?;
        if !view.admin()
            || view.repo.as_deref() != Some(repo)
            || !view
                .pulls
                .iter()
                .any(|p| p.number == number && p.head == head && p.base == base && p.can_merge)
        {
            return Err("Merge is unavailable. Check your role and refresh the PR.".into());
        }
        github::team::merge(project, repo, number, head, base)?;
        self.track(number).map_err(|_| {
            "GitHub accepted the merge. Refresh the team channel to see it.".to_owned()
        })
    }
}
