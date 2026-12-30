//! Pull requests for the thread branch on its GitHub.com origin.
use super::{
    Target,
    command::{bounded, text},
    validate,
};
use crate::login_shell;
use serde_json::Value;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub repo: String,
    pub viewer: String,
    pub head: String,
    pub branch: String,
    pub pr: Option<Pull>,
}

#[derive(Clone, Debug)]
pub struct Pull {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub head: String,
    pub base: String,
    pub checks: Vec<Check>,
    pub comments: Vec<Feedback>,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub name: String,
    pub state: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Feedback {
    pub author: String,
    pub location: Option<String>,
    pub body: String,
}

pub fn load(target: &Target) -> Result<Snapshot, String> {
    Ok(Gh::find()?.inspect(target, None)?.0)
}

pub fn create(
    target: &Target,
    reviewed: &Snapshot,
    base: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<String, String> {
    Gh::find()?.create(target, reviewed, base, title, body, draft)
}

pub fn comment(target: &Target, reviewed: &Snapshot, body: &str) -> Result<(), String> {
    Gh::find()?.comment(target, reviewed, body)
}

/// Why there is nothing to show for a project that is somewhere else, or only here.
pub const ORIGIN: &str =
    "This project isn’t on GitHub yet. Its origin has to be a repository on GitHub.com.";
const STALE: &str = "The repository, branch or pull request changed. Refresh before continuing.";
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
    let origin = ["remote", "get-url", "--all", "origin"].map(OsStr::new);
    text(project, &origin).is_ok_and(|url| repository(&url).is_ok())
}

fn local(target: &Target) -> Result<Snapshot, String> {
    let place = validate(target)?;
    let url = text(
        &target.root,
        &["remote", "get-url", "--all", "origin"].map(OsStr::new),
    )
    .map_err(|_| ORIGIN)?;
    Ok(Snapshot {
        repo: repository(&url)?,
        viewer: String::new(),
        head: place.head()?,
        branch: place.on_branch()?.to_owned(),
        pr: None,
    })
}

const QUERY: &str = r#"query($owner:String!, $name:String!, $branch:String!, $qualified:String!) {
  viewer { login }
  repository(owner:$owner, name:$name) {
    nameWithOwner
    ref(qualifiedName:$qualified) { target { oid } }
    pullRequests(headRefName:$branch, states:[OPEN], first:10) {
      pageInfo { hasNextPage }
      nodes {
        number title headRefName headRefOid baseRefName headRepository { nameWithOwner }
        commits(last:1) { nodes { commit { statusCheckRollup {
          state
          contexts(first:100) {
            pageInfo { hasNextPage }
            nodes {
              ... on CheckRun { name status conclusion detailsUrl }
              ... on StatusContext { context state targetUrl }
            }
          }
        } } } }
        comments(last:100) { nodes { author { login } body createdAt } }
        reviews(last:100) { nodes { author { login } body createdAt } }
        reviewThreads(last:100) { nodes {
          path line originalLine
          comments(last:20) { nodes { author { login } body createdAt } }
        } }
      }
    }
  }
}"#;

mod account;
mod requests;
pub use account::{Account, account, sign_in};
pub use requests::{Asked, Checks, PullRequest, Stage, requests};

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
        target: &Target,
        reviewed: Option<&Snapshot>,
    ) -> Result<(Snapshot, Option<String>), String> {
        let mut snapshot = local(target)?;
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
                &format!("query={QUERY}"),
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
        if !response["errors"].is_null()
            || !string(&repo["nameWithOwner"])?.eq_ignore_ascii_case(&snapshot.repo)
        {
            return Err(INVALID.into());
        }
        let viewer = account::public_login(&response["data"]["viewer"]).ok_or(INVALID)?;
        if reviewed.is_some_and(|old| old.viewer != viewer) {
            return Err("The GitHub account changed. Refresh before publishing.".into());
        }
        snapshot.viewer = viewer.to_owned();
        let prs = &repo["pullRequests"];
        if prs["pageInfo"]["hasNextPage"] != false {
            return Err("Too many open pull requests for this branch. Check GitHub.".into());
        }
        for pr in nodes(prs)? {
            if pr["headRefName"] == snapshot.branch
                && pr["headRepository"]["nameWithOwner"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&snapshot.repo))
            {
                if snapshot.pr.is_some() {
                    return Err("Multiple open pull requests use this branch. Check GitHub.".into());
                }
                snapshot.pr = Some(pull(pr, &snapshot.repo)?);
            }
        }
        if let Some(old) = reviewed {
            let current = local(target)?;
            if current.repo != snapshot.repo
                || current.head != snapshot.head
                || identity(old) != identity(&snapshot)
            {
                return Err(STALE.into());
            }
        }
        Ok((
            snapshot,
            repo["ref"]["target"]["oid"].as_str().map(str::to_owned),
        ))
    }

    fn create(
        &self,
        target: &Target,
        reviewed: &Snapshot,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String, String> {
        if reviewed.pr.is_some()
            || title.trim().is_empty()
            || base == reviewed.branch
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
        let (snapshot, remote) = self.inspect(target, Some(reviewed))?;
        if remote.as_ref() != Some(&snapshot.head) {
            return Err("Push this branch to origin before creating a pull request.".into());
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

    fn comment(&self, target: &Target, reviewed: &Snapshot, body: &str) -> Result<(), String> {
        if body.trim().is_empty() {
            return Err("Enter a comment.".into());
        }
        let (snapshot, _) = self.inspect(target, Some(reviewed))?;
        let pr = snapshot.pr.ok_or(STALE)?;
        self.api(
            &format!("repos/{}/issues/{}/comments", snapshot.repo, pr.number),
            &["-X", "POST", "-f", &format!("body={body}")],
        )?;
        Ok(())
    }
}

fn identity(snapshot: &Snapshot) -> Option<(u64, &str, &str)> {
    snapshot
        .pr
        .as_ref()
        .map(|pr| (pr.number, pr.head.as_str(), pr.base.as_str()))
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

fn pull(pr: &Value, repo: &str) -> Result<Pull, String> {
    let mut checks = Vec::new();
    let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    if !rollup.is_null() {
        let contexts = &rollup["contexts"];
        if contexts["pageInfo"]["hasNextPage"] == true {
            checks.push(Check {
                name: "Overall (showing first 100 checks)".into(),
                state: string(&rollup["state"])?.into(),
                url: None,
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
                url: url
                    .as_str()
                    .filter(|url| url.starts_with("https://"))
                    .map(str::to_owned),
            });
        }
    }
    let mut comments = Vec::new();
    let threads = nodes(&pr["reviewThreads"])?;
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
        (&thread["comments"], location)
    });
    for (group, location) in [(&pr["comments"], None), (&pr["reviews"], None)]
        .into_iter()
        .chain(inline)
    {
        for comment in nodes(group)? {
            let body = string(&comment["body"])?;
            if body.trim().is_empty() {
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
                    body: body.into(),
                },
            ));
        }
    }
    comments.sort_by_key(|(created, _)| std::cmp::Reverse(*created));
    Ok(Pull {
        number: pr["number"].as_u64().ok_or(INVALID)?,
        url: pull_url(repo, pr)?,
        title: string(&pr["title"])?.into(),
        head: string(&pr["headRefOid"])?.into(),
        base: string(&pr["baseRefName"])?.into(),
        checks,
        comments: comments.into_iter().map(|(_, item)| item).collect(),
    })
}
