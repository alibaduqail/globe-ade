//! Project-scoped issue trackers for local threads. Run all operations off the UI thread.
use super::{Stop, Workspace, command::text};
use crate::{
    login_shell,
    process::{Leftovers, Limit, capture},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    ffi::OsStr,
    io::{Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub mod browse;
mod read;
mod related;
pub mod remote;
mod service;
#[cfg(test)]
mod tests;
mod write;

pub use related::{Related, RelatedPull};
pub use service::{Connection, Service, WorkItem, curl, work_item};
pub use write::{Change, Fields, Review};

const ORIGIN: &str = "Issues need a GitHub.com, GitLab.com, Codeberg.org or Gitea.com origin.";
const STALE: &str = "The repository changed. Reopen Issues before continuing.";

const INVALID: &str =
    "The tracker returned incomplete or unrelated issue data. Refresh and try again.";
const FAILED: &str =
    "Could not read issues. Check the tracker login, repository access and connection.";
const UNKNOWN: &str =
    "The tracker did not confirm this change. Check the issue before sending it again.";
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    GitHub,
    GitLab,
    Codeberg,
    Gitea,
    /// Connected to one project on this computer, and never chosen by its remote.
    Service(Service),
}

impl Host {
    pub fn tracker(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Codeberg | Self::Gitea => "forgejo",
            Self::Service(service) => service.tracker(),
        }
    }

    fn valid_repository(self, repo: &str) -> bool {
        let depth = repo.split('/').count();
        repo.len() <= 500
            && depth >= 2
            && (depth == 2 || self == Self::GitLab)
            && repo.split('/').all(|part| {
                !matches!(part, "" | "." | ".." | "-")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
    }

    pub fn domain(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::GitLab => "gitlab.com",
            Self::Codeberg => "codeberg.org",
            Self::Gitea => "gitea.com",
            Self::Service(service) => service.domain(),
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Self::Service(service) => service.noun(),
            _ => "issue",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: Host,
    pub repository: String,
}

impl Target {
    fn path(&self) -> String {
        match self.host {
            Host::GitLab => format!("projects/{}", self.repository.replace('/', "%2F")),
            _ => format!("repos/{}", self.repository),
        }
    }

    fn resolve(workspace: &Workspace) -> Result<Self, String> {
        let path = workspace.check().map_err(|_| STALE)?.into_path();
        let origin = Self::origin(workspace.project())?;
        if path != workspace.project() && Self::origin(&path)? != origin {
            return Err(STALE.into());
        }
        Ok(origin)
    }

    fn origin(root: &Path) -> Result<Self, String> {
        let raw = text(
            root,
            &["remote", "get-url", "--all", "origin"].map(OsStr::new),
        )
        .map_err(|_| ORIGIN)?;
        let (domain, path) = if let Some(value) = raw.strip_prefix("git@") {
            value.split_once(':').ok_or(ORIGIN)?
        } else {
            let (value, port) = if let Some(value) = raw.strip_prefix("https://") {
                (value, ":443")
            } else {
                (raw.strip_prefix("ssh://git@").ok_or(ORIGIN)?, ":22")
            };
            let (address, path) = value.split_once('/').ok_or(ORIGIN)?;
            (address.strip_suffix(port).unwrap_or(address), path)
        };
        let host = match domain.to_ascii_lowercase().as_str() {
            "github.com" => Host::GitHub,
            "gitlab.com" => Host::GitLab,
            "codeberg.org" => Host::Codeberg,
            "gitea.com" => Host::Gitea,
            _ => return Err(ORIGIN.into()),
        };
        let path = path.strip_suffix('/').unwrap_or(path);
        let repo = path.strip_suffix(".git").unwrap_or(path);
        if !host.valid_repository(repo) {
            return Err(ORIGIN.into());
        }
        Ok(Self {
            host,
            repository: repo.into(),
        })
    }

    /// How people name the item there, such as `#12` or `ENG-12`.
    pub fn label(&self, number: u64) -> String {
        match self.host {
            Host::Service(service) => service.label(&self.repository, number),
            _ => format!("#{number}"),
        }
    }

    /// Reads `#12`, or a name that [`Self::label`] gave.
    pub fn number(&self, text: &str) -> Option<u64> {
        let digits = text.rsplit(['#', '-']).next()?;
        if digits == text || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let number = digits.parse().ok()?;
        (text.starts_with('#') && text.len() == digits.len() + 1
            || self.label(number).eq_ignore_ascii_case(text))
        .then_some(number)
    }

    pub fn url(&self, number: u64) -> String {
        if let Host::Service(service) = self.host {
            return service.url(&self.repository, number);
        }
        let marker = if self.host == Host::GitLab {
            "/-/"
        } else {
            "/"
        };
        format!(
            "https://{}/{}{marker}issues/{number}",
            self.host.domain(),
            self.repository
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Client {
    workspace: Workspace,
    target: Target,
    program: PathBuf,
    link: Option<Box<service::Link>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Open,
    Closed,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Updated,
    Created,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Involvement {
    #[default]
    All,
    Assigned,
    Authored,
    Mentioned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    pub state: Option<State>,
    pub sort: Sort,
    pub involvement: Involvement,
    pub query: String,
    pub labels: Vec<String>,
    pub assignee: String,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            state: Some(State::Open),
            sort: Sort::Updated,
            involvement: Involvement::All,
            query: String::new(),
            labels: Vec::new(),
            assignee: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    id: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub body: String,
    pub state: State,
    /// The tracker's own name for the state, where a project chooses its names.
    pub status: Option<String>,
    pub author: Option<String>,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub comment_count: u64,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
}

pub struct Page {
    pub issues: Vec<Issue>,
    pub more: bool,
}

impl Client {
    pub fn open(workspace: &Workspace) -> Result<Self, String> {
        let target = Target::resolve(workspace)?;
        let (cli, help) = match target.host {
            Host::GitHub => (
                "gh",
                "Install GitHub CLI and sign in under Settings → GitHub.",
            ),
            Host::GitLab => (
                "glab",
                "Install GitLab CLI and run glab auth login for gitlab.com.",
            ),
            _ => (
                "gt",
                "Install Gitea CLI 2 and run gt auth login for this host.",
            ),
        };
        login_shell::wait();
        let program = login_shell::find(cli).ok_or(help)?;
        Ok(Self {
            workspace: workspace.clone(),
            target,
            program,
            link: None,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_program(workspace: &Workspace, program: PathBuf) -> Result<Self, String> {
        Ok(Self {
            workspace: workspace.clone(),
            target: Target::resolve(workspace)?,
            program,
            link: None,
        })
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn verify(&self) -> Result<(), String> {
        if let Some(link) = &self.link {
            return link.verify(&self.workspace);
        }
        if Target::resolve(&self.workspace)? != self.target {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn requests<'a>(&'a self, stop: &'a Stop) -> Requests<'a> {
        Requests {
            client: self,
            stop,
            deadline: Instant::now() + Duration::from_secs(55),
        }
    }
}

struct Requests<'a> {
    client: &'a Client,
    stop: &'a Stop,
    deadline: Instant,
}

impl Requests<'_> {
    fn get(&self, path: &str) -> Result<Value, String> {
        self.api("GET", path, None)
    }

    fn api(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        self.api_if(method, path, body, || Ok(()))
    }

    fn api_if(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        authorize: impl FnOnce() -> Result<(), String>,
    ) -> Result<Value, String> {
        if self.stop.stopped() || Instant::now() >= self.deadline {
            return Err(FAILED.into());
        }
        self.client.verify()?;
        let target = self.client.target();
        let host = target.host.domain();
        let mut cmd = Command::new(&self.client.program);
        cmd.current_dir("/")
            .env("PWD", "/")
            .env("PATH", login_shell::agent_path())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GLAB_CHECK_UPDATE", "false")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("NO_COLOR", "1")
            .env_remove("GH_REPO")
            .env_remove("GH_HOST")
            .env_remove("GITLAB_HOST")
            .env_remove("GLAB_HOST")
            .env_remove("GH_DEBUG")
            .env_remove("DEBUG")
            .arg("api")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let forgejo = matches!(target.host, Host::Codeberg | Host::Gitea);
        if forgejo {
            cmd.args(["--host", &format!("https://{host}")]);
        } else {
            cmd.args([path, "--hostname", host]);
        }
        cmd.args(["--method", method]);
        if let Some(value) = body {
            // Keep issue bodies off the process command line and out of named files.
            let mut input =
                tempfile::tempfile().map_err(|_| "Could not prepare the issue change.")?;
            serde_json::to_writer(&mut input, value).map_err(|_| INVALID)?;
            input
                .flush()
                .and_then(|_| input.rewind())
                .map_err(|_| INVALID)?;
            cmd.stdin(input).args(["--input", "-"]);
            if !forgejo {
                cmd.args(["--header", "Content-Type: application/json"]);
            }
        }
        if forgejo {
            cmd.arg(format!("https://{host}/api/v1/{path}"));
        }
        let left = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or(FAILED)?;
        let error = if body.is_some() { UNKNOWN } else { FAILED };
        authorize()?;
        let output = capture(
            &mut cmd,
            left.min(Duration::from_secs(25)),
            Limit::Complete(MAX_RESPONSE),
            Leftovers::Stop,
            |_| self.stop.stopped(),
        )
        .map_err(|_| error)?;
        if !output.status.success() {
            if output.status.code() == Some(4) && body.is_none() {
                return Err(format!(
                    "Sign in to {host} with its CLI, then refresh Issues."
                ));
            }
            return Err(error.into());
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|_| if body.is_some() { UNKNOWN } else { INVALID }.into())
    }
}

#[derive(Clone, Debug)]
pub struct Comment {
    pub id: String,
    pub author: Option<String>,
    pub body: String,
    pub created_at: String,
}

/// One state that an item can go to from where it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    id: String,
    pub name: String,
    pub state: State,
}

pub struct Detail {
    pub issue: Issue,
    pub related: Option<Related>,
    pub comments: Vec<Comment>,
    pub more: bool,
    pub comments_unavailable: bool,
    /// Empty where an issue is only open or closed.
    pub moves: Vec<Move>,
}
