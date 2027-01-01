//! The agent can read only the origin of its verified checkout. It never supplies
//! URLs, job IDs, command flags, GraphQL text or credentials.
use super::{Change, Gh, INVALID, ORIGIN, STALE, Workspace, nodes, origin_name, string};
use crate::process::{self, Leftovers, Limit};
use serde_json::Value;
use std::{
    process::Stdio,
    time::{Duration, Instant},
};

pub struct Reader {
    pub(super) cli: Gh,
    pub(super) workspace: Workspace,
    repo: String,
    deadline: Instant,
}

pub struct Inspection<'a> {
    pub(super) reader: &'a Reader,
    pub(super) number: u64,
    viewer: Option<String>,
    pub(super) repository: Value,
    data: Value,
}

impl Gh {
    pub(super) fn reader(
        &self,
        workspace: &Workspace,
        repository: Option<&str>,
    ) -> Result<Reader, String> {
        let repo = origin_name(workspace.project())?;
        if repository.is_some_and(|name| !name.eq_ignore_ascii_case(&repo)) {
            return Err("Only the current thread’s GitHub repository is available.".into());
        }
        let reader = Reader {
            cli: Gh(self.0.clone()),
            workspace: workspace.clone(),
            repo,
            deadline: Instant::now() + Duration::from_secs(55),
        };
        reader.verify()?;
        Ok(reader)
    }
}

const DETAIL: &str = r#"query ReadPull($owner:String!,$name:String!,$number:Int!,$conversation:Boolean!) {
  viewer { login }
  repository(owner:$owner,name:$name) {
    nameWithOwner viewerPermission autoMergeAllowed mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed
    defaultBranchRef { name }
    pullRequest(number:$number) {
      id number title body state isDraft author { login } updatedAt
      viewerCanClose viewerCanReopen viewerCanUpdate viewerDidAuthor viewerCanLabel reviewDecision ...MergeDetails
      headRefName baseRefName headRefOid baseRefOid headRepository { nameWithOwner } changedFiles additions deletions
      labels(first:50) {nodes{name}}
      reviewRequests(first:50) {nodes{requestedReviewer{ ... on User{login} ... on Team{slug organization{login}} }}}
      commits(last:1) { nodes { commit { oid statusCheckRollup {
        state contexts(first:100) {
          pageInfo { hasNextPage }
          nodes {
            ... on CheckRun { name status conclusion detailsUrl checkSuite { app { slug } workflowRun { url } } }
            ... on StatusContext { context state description targetUrl }
          }
        }
      } } } }
      comments(last:50) @include(if:$conversation) { pageInfo { hasPreviousPage } nodes {
        id body createdAt lastEditedAt author { login } isMinimized
      } }
      reviews(last:50) @include(if:$conversation) { pageInfo { hasPreviousPage } nodes {
        id body state createdAt lastEditedAt author { login } isMinimized
      } }
      reviewThreads(last:100) { pageInfo { hasPreviousPage } nodes {
        id path line isOutdated isResolved viewerCanResolve viewerCanUnresolve viewerCanReply
        comments(last:10) @include(if:$conversation) { pageInfo { hasPreviousPage } nodes {
          id body createdAt lastEditedAt author { login } isMinimized
        } }
      } }
    }
  }
}"#;

const LIST: &str = r#"query ListPulls($owner:String!,$name:String!,$first:Int!,$after:String) {
  viewer { login }
  repository(owner:$owner,name:$name) {
    nameWithOwner
    pullRequests(states:[OPEN,CLOSED,MERGED],first:$first,after:$after,orderBy:{field:UPDATED_AT,direction:DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number title state isDraft createdAt updatedAt author { login } headRefName baseRefName reviewDecision
        commits(last:1) { nodes { commit { statusCheckRollup { state } } } }
        reviewRequests(first:50) { nodes { requestedReviewer { ... on User { login } } } }
        reviews(last:50) { nodes { author { login } } }
      }
    }
  }
}"#;

impl Reader {
    #[cfg(feature = "test-support")]
    pub fn with_program(
        workspace: &Workspace,
        program: std::path::PathBuf,
    ) -> Result<Self, String> {
        Gh(program).reader(workspace, None)
    }

    pub fn open(workspace: &Workspace, repository: Option<&str>) -> Result<Self, String> {
        Gh::find()?.reader(workspace, repository)
    }

    pub fn repository(&self) -> &str {
        &self.repo
    }

    pub fn verify(&self) -> Result<(), String> {
        if Instant::now() >= self.deadline {
            return Err("GitHub took too long to respond.".into());
        }
        let checked = self.workspace.check().map_err(|_| STALE)?;
        if origin_name(self.workspace.project())? != self.repo
            || origin_name(&checked.into_path())? != self.repo
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub(super) fn query(&self, query: &str, fields: &[&str]) -> Result<Value, String> {
        self.verify()?;
        let (owner, name) = self.repo.split_once('/').ok_or(ORIGIN)?;
        let operation = format!("query={query}");
        let owner = format!("owner={owner}");
        let name = format!("name={name}");
        let mut args = vec!["-f", &operation, "-f", &owner, "-f", &name];
        args.extend_from_slice(fields);
        let result = self.cli.api("graphql", &args)?;
        let repo = string(&result["data"]["repository"]["nameWithOwner"])?;
        if !result["errors"].is_null() || !repo.eq_ignore_ascii_case(&self.repo) {
            return Err(INVALID.into());
        }
        self.verify()?;
        Ok(result)
    }

    pub fn list(&self, state: &str, limit: usize, cursor: Option<&str>) -> Result<Value, String> {
        let states = match state {
            "open" => "OPEN",
            "closed" => "CLOSED",
            "merged" => "MERGED",
            "all" => "OPEN,CLOSED,MERGED",
            _ => return Err("Choose open, closed, merged or all.".into()),
        };
        if !(1..=100).contains(&limit)
            || cursor
                .is_some_and(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
        {
            return Err("Use a list limit from 1 to 100 and a cursor from a previous page.".into());
        }
        let first = format!("first={limit}");
        let after = format!("after={}", cursor.unwrap_or_default());
        let mut fields = vec!["-F", first.as_str()];
        if cursor.is_some() {
            fields.extend(["-f", after.as_str()]);
        }
        let mut result = self.query(&LIST.replace("OPEN,CLOSED,MERGED", states), &fields)?;
        let data = &mut result["data"];
        let entries = nodes(&data["repository"]["pullRequests"])?;
        if entries.len() > limit
            || entries
                .iter()
                .any(|pr| pr["number"].as_u64().is_none_or(|n| n == 0))
        {
            return Err(INVALID.into());
        }
        Ok(data.take())
    }

    pub fn branch_number(&self) -> Result<u64, String> {
        self.verify()?;
        let place = self.workspace.place().map_err(|_| STALE)?;
        let branch = place.on_branch()?.to_owned();
        let mut found = self
            .cli
            .requests(self.workspace.project(), std::slice::from_ref(&branch))?;
        found
            .remove(&branch)
            .flatten()
            .filter(|pr| pr.open())
            .map(|pr| pr.number)
            .ok_or_else(|| "No open pull request for this branch. Specify its number.".into())
    }

    pub fn pull(&self, number: Option<u64>, conversation: bool) -> Result<Inspection<'_>, String> {
        let number = match number {
            Some(n) if n > 0 && n <= i32::MAX as u64 => n,
            Some(_) => return Err("Use a positive pull request number.".into()),
            None => self.branch_number()?,
        };
        let mut response = self.query(
            &format!("{DETAIL}{}", super::merge::FIELDS),
            &[
                "-F",
                &format!("number={number}"),
                "-F",
                &format!("conversation={conversation}"),
            ],
        )?;
        let data = response["data"]["repository"]["pullRequest"].take();
        let oid = string(&data["headRefOid"])?;
        if data["number"] != number
            || !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
            || data["commits"]["nodes"][0]["commit"]["oid"] != oid
        {
            return Err(INVALID.into());
        }
        Ok(Inspection {
            reader: self,
            number,
            viewer: super::account::public_login(&response["data"]["viewer"]).map(str::to_owned),
            repository: response["data"]["repository"].take(),
            data,
        })
    }
}

impl Inspection<'_> {
    pub fn detail(&self) -> Result<super::Pull, String> {
        super::pull(
            &self.data,
            &self.repository,
            self.reader.repository(),
            self.viewer.as_deref().ok_or(INVALID)?,
        )
    }

    pub fn data(&self) -> &Value {
        &self.data
    }

    pub fn artifacts(&self, page: u32) -> Result<Value, String> {
        self.reader.verify()?;
        let head = string(&self.data["headRefOid"])?;
        let url = format!(
            "repos/{}/pulls/{}/artifacts?per_page=5&page={page}&commit_oid={head}",
            self.reader.repo, self.number
        );
        let result = self.reader.cli.api(&url, &[])?;
        if result.as_array().is_none_or(|rows| {
            rows.len() > 5
                || rows
                    .iter()
                    .any(|row| !row["commit_oid"].is_null() && row["commit_oid"] != head)
        }) {
            return Err(INVALID.into());
        }
        Ok(result)
    }

    pub fn files(&self, page: u64) -> Result<Vec<Change>, String> {
        let count = self.data["changedFiles"].as_u64().ok_or(INVALID)?;
        if count == 0 && page == 0 {
            return Ok(Vec::new());
        }
        self.reader.verify()?;
        let output = self
            .reader
            .cli
            .file_page(&self.reader.repo, self.number, count, page)?;
        let current = self.reader.pull(Some(self.number), false)?;
        if current.viewer != self.viewer {
            return Err(super::ACCOUNT_CHANGED.into());
        }
        if current.data["headRefOid"] != self.data["headRefOid"]
            || current.data["baseRefOid"] != self.data["baseRefOid"]
        {
            return Err(STALE.into());
        }
        Ok(output)
    }

    pub fn job(&self, index: usize) -> Result<u64, String> {
        let unavailable = "No GitHub Actions log is available for this check.";
        let contexts = &self.data["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
        let check = nodes(contexts)?.get(index).ok_or(unavailable)?;
        job_id(self.reader.repository(), check)
    }

    pub fn log(&self, index: usize) -> Result<String, String> {
        let unavailable = "No GitHub Actions log is available for this check.";
        let job = self.job(index)?;
        self.reader.verify()?;
        let path = format!("repos/{}/actions/jobs/{job}/logs", self.reader.repo);
        let mut cmd = self.reader.cli.command();
        cmd.args(["api", &path, "--hostname", "github.com"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let timeout = self
            .reader
            .deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(10));
        let result = process::capture(
            &mut cmd,
            timeout,
            Limit::Complete(2 << 20),
            Leftovers::Stop,
            |_| false,
        )
        .map_err(|_| "The job log was unavailable or exceeded 2 MiB.")?;
        if !result.status.success() {
            return Err(unavailable.into());
        }
        Ok(String::from_utf8_lossy(&result.stdout).into_owned())
    }
}

pub(super) fn job_id(repo: &str, check: &Value) -> Result<u64, String> {
    workflow_job(repo, check).map(|(_, id)| id)
}

pub(super) fn workflow_job(repo: &str, check: &Value) -> Result<(u64, u64), String> {
    let unavailable = "No GitHub Actions log is available for this check.";
    let suite = &check["checkSuite"];
    if suite["app"]["slug"] != "github-actions" {
        return Err(unavailable.into());
    }
    // WorkflowRun.databaseId is an optional GraphQL Int. Run IDs can exceed its range.
    let prefix = format!(
        "https://github.com/{}/actions/runs/",
        repo.to_ascii_lowercase()
    );
    let run_url = suite["workflowRun"]["url"]
        .as_str()
        .ok_or(unavailable)?
        .to_ascii_lowercase();
    let run = run_url
        .strip_prefix(&prefix)
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .ok_or(unavailable)?;
    let details = check["detailsUrl"]
        .as_str()
        .ok_or(unavailable)?
        .to_ascii_lowercase();
    let job = details
        .split(['?', '#'])
        .next()
        .and_then(|path| path.strip_prefix(&format!("{prefix}{run}/job/")))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .ok_or(unavailable)?;
    Ok((run, job))
}
