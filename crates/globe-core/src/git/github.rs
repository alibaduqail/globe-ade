//! Pull requests for the thread branch on its GitHub.com origin.
use super::{
    Workspace,
    command::{bounded, text},
};
use crate::login_shell;
use serde_json::Value;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub mod team;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub repo: String,
    pub viewer: String,
    pub default_branch: Option<String>,
    pub head: String,
    pub branch: String,
    pub pr: Option<Pull>,
}

#[derive(Clone, Debug)]
pub struct Pull {
    pub id: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub head: String,
    pub base: String,
    pub base_oid: String,
    pub stage: Stage,
    pub access: Access,
    pub metadata: Metadata,
    pub description: String,
    pub author: Option<String>,
    pub decision: Option<String>,
    pub files: u64,
    pub additions: u64,
    pub deletions: u64,
    pub checks: Vec<Check>,
    pub comments: Vec<Feedback>,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub name: String,
    pub state: String,
    pub url: Option<String>,
    pub job: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Feedback {
    pub author: String,
    pub location: Option<String>,
    pub body: String,
    pub thread: Option<Thread>,
}

pub fn load(target: impl Into<Workspace>) -> Result<Snapshot, String> {
    Ok(Gh::find()?.inspect(target, None)?.0)
}

pub fn create(
    target: impl Into<Workspace>,
    reviewed: &Snapshot,
    base: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<String, String> {
    Gh::find()?.create(target, reviewed, base, title, body, draft)
}

pub fn comment(
    target: impl Into<Workspace>,
    reviewed: &Snapshot,
    body: &str,
) -> Result<(), String> {
    Gh::find()?.comment(target, reviewed, body)
}

/// Why there is nothing to show for a project that is somewhere else, or only here.
pub const ORIGIN: &str =
    "This project isn’t on GitHub yet. Its origin has to be a repository on GitHub.com.";
const STALE: &str = "The repository, branch or pull request changed. Refresh before continuing.";
const ACCOUNT_CHANGED: &str = "The GitHub account changed. Refresh before publishing.";
const INVALID: &str = "Unexpected response from GitHub. Refresh to check the pull request.";

fn repository(url: &str) -> Result<String, String> {
    let path = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .into_iter()
    .find_map(|prefix| url.strip_prefix(prefix))
    .ok_or(ORIGIN)?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let repo = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = repo.split_once('/').ok_or(ORIGIN)?;
    if owner.is_empty()
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || matches!(name, "" | "." | "..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(ORIGIN.into());
    }
    Ok(repo.to_owned())
}

/// Whether the project's `origin` is on GitHub.com. Without one, or with one
/// elsewhere, there are no pull requests to show.
pub fn hosts(project: &Path) -> bool {
    origin_name(project).is_ok()
}

/// The local GitHub.com owner/repository, without contacting GitHub.
pub fn origin_name(project: &Path) -> Result<String, String> {
    let args = ["remote", "get-url", "--all", "origin"].map(OsStr::new);
    repository(&text(project, &args).map_err(|_| ORIGIN)?)
}

fn local(target: &Workspace) -> Result<Snapshot, String> {
    if matches!(target, Workspace::Project(_)) {
        return Err("Select a repository before opening a pull request.".into());
    }
    let place = target.place()?;
    Ok(Snapshot {
        repo: origin_name(&place.root)?,
        viewer: String::new(),
        default_branch: None,
        head: place.head()?,
        branch: place.on_branch()?.to_owned(),
        pr: None,
    })
}

const QUERY: &str = r#"query($owner:String!, $name:String!, $branch:String!, $qualified:String!) {
  viewer { login }
  repository(owner:$owner, name:$name) {
    nameWithOwner viewerPermission autoMergeAllowed mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed
    defaultBranchRef { name }
    ref(qualifiedName:$qualified) { target { oid } }
    pullRequests(headRefName:$branch, states:[OPEN], first:10) {
      pageInfo { hasNextPage }
      nodes {
        id number title headRefName headRefOid baseRefName baseRefOid headRepository { nameWithOwner }
        state isDraft body author { login } reviewDecision ...MergeDetails changedFiles additions deletions
        viewerDidAuthor viewerCanClose viewerCanReopen viewerCanUpdate viewerCanLabel updatedAt
        labels(first:50) {nodes{name}}
        reviewRequests(first:50) {nodes{requestedReviewer{ ... on User{login} ... on Team{slug organization{login}} }}}
        commits(last:1) { nodes { commit { statusCheckRollup {
          state
          contexts(first:100) {
            pageInfo { hasNextPage }
            nodes {
              ... on CheckRun { name status conclusion detailsUrl checkSuite { app { slug } workflowRun { url } } }
              ... on StatusContext { context state targetUrl }
            }
          }
        } } } }
        comments(last:100) { nodes { author { login } body createdAt } }
        reviews(last:100) { nodes { author { login } body createdAt state } }
        reviewThreads(last:100) { nodes {
          id path line originalLine isResolved isOutdated viewerCanReply viewerCanResolve viewerCanUnresolve
          comments(last:20) { nodes { id author { login } body createdAt } }
        } }
      }
    }
    recent:pullRequests(headRefName:$branch, states:[CLOSED, MERGED], first:10, orderBy:{field:UPDATED_AT,direction:DESC}) {
      nodes {
        id number title headRefName headRefOid baseRefName baseRefOid headRepository { nameWithOwner }
        state isDraft viewerCanReopen
      }
    }
  }
}"#;

mod account;
mod actions;
mod browse;
mod files;
mod inspection;
mod join;
mod merge;
mod publication;
mod requests;
mod stack;
mod watch;
pub use account::{Account, account, sign_in};
pub use actions::{Access, Action, Merge, ReviewLine, Thread, Verdict, apply};
pub use browse::{Filter, Match, Matches, Metadata};
pub use files::{Change, FILES_PER_PAGE, files};
pub use inspection::{Inspection, Reader};
pub use join::{Joined, StackJoin};
pub use merge::{MergePlan, MergeStatus};
pub use publication::{Approval, LineComment, Mutation, Opening};
pub use requests::{Asked, Checks, PullRequest, Stage, requests};
pub use stack::{Layer, Stack};
pub use watch::{WatchStatus, watch_status};

struct Gh(PathBuf);

impl Gh {
    fn find() -> Result<Self, String> {
        login_shell::wait();
        login_shell::find("gh")
            .map(Self)
            .ok_or_else(|| "Install GitHub CLI, then open Settings → GitHub to sign in.".into())
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.0);
        cmd.current_dir("/")
            .env("PWD", "/")
            .env("PATH", login_shell::agent_path())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env_remove("GH_REPO")
            .env_remove("GH_HOST");
        cmd
    }

    fn api(&self, endpoint: &str, args: &[&str]) -> Result<Value, String> {
        let mut cmd = self.command();
        cmd.args(["api", endpoint, "--hostname", "github.com"])
            .args(args);
        let output = bounded(&mut cmd, "GitHub CLI", Duration::from_secs(30))?;
        if !output.status.success() {
            // Diagnostics can include credentials or a private request body.
            return Err(
                "GitHub request failed. Check Settings → GitHub, repository access and connectivity."
                    .into(),
            );
        }
        serde_json::from_slice(&output.stdout).map_err(|_| INVALID.into())
    }

    fn inspect(
        &self,
        target: impl Into<Workspace>,
        reviewed: Option<&Snapshot>,
    ) -> Result<(Snapshot, Option<String>), String> {
        let target = target.into();
        let mut snapshot = local(&target)?;
        if let Some(old) = reviewed
            && (old.repo != snapshot.repo
                || old.head != snapshot.head
                || old.branch != snapshot.branch)
        {
            return Err(STALE.into());
        }
        let (owner, name) = snapshot.repo.split_once('/').ok_or(ORIGIN)?;
        let response = self.api(
            "graphql",
            &[
                "-f",
                &format!("query={QUERY}{}", merge::FIELDS),
                "-f",
                &format!("owner={owner}"),
                "-f",
                &format!("name={name}"),
                "-f",
                &format!("branch={}", snapshot.branch),
                "-f",
                &format!("qualified=refs/heads/{}", snapshot.branch),
            ],
        )?;
        let repo = &response["data"]["repository"];
        let viewer = account::public_login(&response["data"]["viewer"]).ok_or(INVALID)?;
        if !response["errors"].is_null()
            || !string(&repo["nameWithOwner"])?.eq_ignore_ascii_case(&snapshot.repo)
        {
            return Err(INVALID.into());
        }
        if reviewed.is_some_and(|old| old.viewer != viewer) {
            return Err(ACCOUNT_CHANGED.into());
        }
        snapshot.viewer = viewer.to_owned();
        snapshot.default_branch = repo["defaultBranchRef"]["name"].as_str().map(str::to_owned);
        let prs = &repo["pullRequests"];
        if prs["pageInfo"]["hasNextPage"] != false {
            return Err("Too many open pull requests for this branch. Check GitHub.".into());
        }
        let same_branch = |pr: &Value| {
            pr["headRefName"] == snapshot.branch
                && pr["headRepository"]["nameWithOwner"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&snapshot.repo))
        };
        for pr in nodes(prs)? {
            if same_branch(pr) {
                if snapshot.pr.is_some() {
                    return Err("Multiple open pull requests use this branch. Check GitHub.".into());
                }
                let detail = pull(pr, repo, &snapshot.repo, viewer)?;
                if !detail.open() {
                    return Err(INVALID.into());
                }
                snapshot.pr = Some(detail);
            }
        }
        if snapshot.pr.is_none()
            && !repo["recent"].is_null()
            && let Some(pr) = nodes(&repo["recent"])?
                .iter()
                .find(|pr| same_branch(pr) && pr["headRefOid"] == snapshot.head)
        {
            let detail = pull(pr, repo, &snapshot.repo, viewer)?;
            if detail.open() {
                return Err(INVALID.into());
            }
            snapshot.pr = Some(detail);
        }
        let current = local(&target)?;
        if current.repo != snapshot.repo
            || current.head != snapshot.head
            || current.branch != snapshot.branch
            || reviewed.is_some_and(|old| identity(old) != identity(&snapshot))
        {
            return Err(STALE.into());
        }
        Ok((
            snapshot,
            repo["ref"]["target"]["oid"].as_str().map(str::to_owned),
        ))
    }

    fn create(
        &self,
        target: impl Into<Workspace>,
        reviewed: &Snapshot,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String, String> {
        let (snapshot, remote) = self.inspect(target, Some(reviewed))?;
        if remote.as_ref() != Some(&snapshot.head) {
            return Err("Push this branch to origin before creating a pull request.".into());
        }
        self.open_pull(&snapshot, base, title, body, draft)
    }

    fn open_pull(
        &self,
        snapshot: &Snapshot,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String, String> {
        if snapshot.pr.as_ref().is_some_and(Pull::open)
            || title.trim().is_empty()
            || base == snapshot.branch
            || text(
                std::path::Path::new("/"),
                &["check-ref-format", "--branch", base].map(OsStr::new),
            )
            .as_deref()
                != Ok(base)
        {
            return Err(
                "Enter a title and a different, valid base branch for a new pull request.".into(),
            );
        }
        let result = self.api(
            &format!("repos/{}/pulls", snapshot.repo),
            &[
                "-X",
                "POST",
                "-f",
                &format!("head={}", snapshot.branch),
                "-f",
                &format!("base={base}"),
                "-f",
                &format!("title={title}"),
                "-f",
                &format!("body={body}"),
                "-F",
                &format!("draft={draft}"),
            ],
        )?;
        pull_url(&snapshot.repo, &result)
    }

    fn comment(
        &self,
        target: impl Into<Workspace>,
        reviewed: &Snapshot,
        body: &str,
    ) -> Result<(), String> {
        if body.trim().is_empty() {
            return Err("Enter a comment.".into());
        }
        let (snapshot, _) = self.inspect(target, Some(reviewed))?;
        let pr = snapshot.pr.filter(Pull::open).ok_or(STALE)?;
        self.api(
            &format!("repos/{}/issues/{}/comments", snapshot.repo, pr.number),
            &["-X", "POST", "-f", &format!("body={body}")],
        )?;
        Ok(())
    }
}

fn identity(snapshot: &Snapshot) -> Option<(&str, u64, &str, &str, &str, Stage, &str)> {
    snapshot.pr.as_ref().map(|pr| {
        (
            pr.id.as_str(),
            pr.number,
            pr.head.as_str(),
            pr.base.as_str(),
            pr.base_oid.as_str(),
            pr.stage,
            pr.access.viewer.as_str(),
        )
    })
}

fn nodes(value: &Value) -> Result<&[Value], String> {
    value["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| INVALID.into())
}

fn string(value: &Value) -> Result<&str, String> {
    value.as_str().ok_or_else(|| INVALID.into())
}

fn pull_url(repo: &str, value: &Value) -> Result<String, String> {
    let number = value["number"].as_u64().ok_or(INVALID)?;
    Ok(format!("https://github.com/{repo}/pull/{number}"))
}

fn stage(pr: &Value) -> Result<Stage, String> {
    Ok(match string(&pr["state"])? {
        "OPEN" if pr["isDraft"] == true => Stage::Draft,
        "OPEN" if pr["isDraft"] == false => Stage::Open,
        "CLOSED" => Stage::Closed,
        "MERGED" => Stage::Merged,
        _ => return Err(INVALID.into()),
    })
}

fn pull(pr: &Value, repository: &Value, repo: &str, viewer: &str) -> Result<Pull, String> {
    let stage = stage(pr)?;
    let mut checks = Vec::new();
    let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    if !rollup.is_null() {
        let contexts = &rollup["contexts"];
        if contexts["pageInfo"]["hasNextPage"] == true {
            checks.push(Check {
                name: "Overall (showing first 100 checks)".into(),
                state: string(&rollup["state"])?.into(),
                url: None,
                job: None,
            });
        }
        for check in nodes(contexts)? {
            let (name, state, url) = if let Some(name) = check["name"].as_str() {
                (
                    name,
                    check["conclusion"]
                        .as_str()
                        .unwrap_or(string(&check["status"])?),
                    &check["detailsUrl"],
                )
            } else {
                (
                    string(&check["context"])?,
                    string(&check["state"])?,
                    &check["targetUrl"],
                )
            };
            checks.push(Check {
                name: name.into(),
                state: state.into(),
                job: inspection::job_id(repo, check).ok(),
                url: url
                    .as_str()
                    .filter(|url| url.starts_with("https://"))
                    .map(str::to_owned),
            });
        }
    }
    let mut comments = Vec::new();
    let conversation =
        matches!(stage, Stage::Draft | Stage::Open) || pr["comments"]["nodes"].is_array();
    let threads = if conversation {
        nodes(&pr["reviewThreads"])?
    } else {
        &[]
    };
    let inline = threads.iter().map(|thread| {
        let location = thread["path"].as_str().map(|path| {
            match thread["line"]
                .as_u64()
                .or_else(|| thread["originalLine"].as_u64())
            {
                Some(line) => format!("{path}:{line}"),
                None => path.into(),
            }
        });
        (&thread["comments"], location, Thread::read(thread))
    });
    for (group, location, thread) in [(&pr["comments"], None, None), (&pr["reviews"], None, None)]
        .into_iter()
        .filter(|_| conversation)
        .chain(inline)
    {
        for comment in nodes(group)? {
            let body = string(&comment["body"])?;
            let prefix = match comment["state"].as_str() {
                Some("APPROVED") => "Approved",
                Some("CHANGES_REQUESTED") => "Requested changes",
                _ => "",
            };
            if body.trim().is_empty() && prefix.is_empty() {
                continue;
            }
            comments.push((
                string(&comment["createdAt"])?,
                Feedback {
                    author: comment["author"]["login"]
                        .as_str()
                        .unwrap_or("deleted")
                        .into(),
                    location: location.clone(),
                    body: [prefix, body]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    thread: thread.clone(),
                },
            ));
        }
    }
    comments.sort_by_key(|(created, _)| std::cmp::Reverse(*created));
    Ok(Pull {
        id: string(&pr["id"])?.into(),
        number: pr["number"].as_u64().ok_or(INVALID)?,
        url: pull_url(repo, pr)?,
        title: string(&pr["title"])?.into(),
        head: string(&pr["headRefOid"])?.into(),
        base: string(&pr["baseRefName"])?.into(),
        base_oid: string(&pr["baseRefOid"])?.into(),
        stage,
        access: Access::read(pr, repository, stage, viewer),
        metadata: Metadata::read(pr),
        description: pr["body"].as_str().unwrap_or_default().into(),
        author: pr["author"]["login"].as_str().map(str::to_owned),
        decision: pr["reviewDecision"].as_str().map(str::to_owned),
        files: pr["changedFiles"].as_u64().unwrap_or(0),
        additions: pr["additions"].as_u64().unwrap_or(0),
        deletions: pr["deletions"].as_u64().unwrap_or(0),
        checks,
        comments: comments.into_iter().map(|(_, item)| item).collect(),
    })
}
