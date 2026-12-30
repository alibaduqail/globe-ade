//! Agent proposals carry their exact GitHub subject across the desktop decision.
//! Re-read the PR before sending. A proposal never grants a general-purpose API call.
use super::{Action, Gh, INVALID, Inspection, Pull, Reader, STALE, Snapshot, Verdict, Workspace};
use crate::git::command::bounded;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    time::Duration,
};

#[derive(Clone)]
pub struct LineComment {
    pub path: String,
    pub line: u32,
    pub start: Option<u32>,
    pub before: bool,
    pub body: String,
}

#[derive(Clone)]
pub enum Mutation {
    Change(Action),
    Join(Box<super::StackJoin>),
    Comment(String),
    Edit {
        title: Option<String>,
        body: Option<String>,
    },
    Labels(Vec<String>),
    RemoveLabel(String),
    Reviewers(Vec<String>),
    Review(Verdict, String, Vec<LineComment>),
    Rerun(Vec<u64>),
}

pub struct Approval {
    pull: Pull,
    updated: Option<String>,
    action: Mutation,
}

pub struct Opening {
    pub snapshot: Snapshot,
    pub viewer: String,
    pub default_branch: String,
    pub pushed: bool,
    target: Workspace,
}

impl Reader {
    pub fn opening(&self) -> Result<Opening, String> {
        let target = match &self.workspace {
            Workspace::Project(path) => Workspace::repository(path)?,
            other => other.clone(),
        };
        let (snapshot, remote) = self.cli.inspect(target.clone(), None)?;
        self.verify()?;
        if snapshot.repo != self.repository() {
            return Err(STALE.into());
        }
        Ok(Opening {
            pushed: remote.as_ref() == Some(&snapshot.head),
            viewer: snapshot.viewer.clone(),
            default_branch: snapshot.default_branch.clone().ok_or(INVALID)?,
            snapshot,
            target,
        })
    }

    pub fn publish(
        &self,
        opening: &Opening,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
        active: impl FnOnce() -> bool,
    ) -> Result<String, String> {
        self.verify()?;
        if self.repository() != opening.snapshot.repo || !opening.pushed {
            return Err(STALE.into());
        }
        let now = self.opening()?;
        if now.viewer != opening.viewer
            || now.target != opening.target
            || now.snapshot.head != opening.snapshot.head
            || now.snapshot.branch != opening.snapshot.branch
            || !now.pushed
            || !active()
        {
            return Err(STALE.into());
        }
        self.cli.open_pull(&now.snapshot, base, title, body, draft)
    }
}

impl Inspection<'_> {
    pub fn approval(&self, action: Mutation) -> Result<Approval, String> {
        let pull = self.detail()?;
        self.validate(&pull, &action)?;
        Ok(Approval {
            pull,
            updated: self.data()["updatedAt"].as_str().map(str::to_owned),
            action,
        })
    }

    fn validate(&self, pr: &Pull, action: &Mutation) -> Result<(), String> {
        let valid = match action {
            Mutation::Change(action) => {
                if matches!(action, Action::Inline(_, _)) {
                    return Err(INVALID.into());
                }
                return action.validate(pr);
            }
            Mutation::Comment(body) => pr.open() && !body.trim().is_empty(),
            Mutation::Join(join) => join.applies_to(pr),
            Mutation::Edit { title, body } => {
                self.data()["viewerCanUpdate"] == true
                    && (title.is_some() || body.is_some())
                    && title.as_ref().is_none_or(|t| !t.trim().is_empty())
            }
            Mutation::Labels(labels) => {
                self.data()["viewerCanLabel"] == true && !labels.is_empty() && labels.len() <= 25
            }
            Mutation::RemoveLabel(label) => {
                self.data()["viewerCanLabel"] == true
                    && !label.is_empty()
                    && !matches!(label.as_str(), "." | "..")
            }
            Mutation::Reviewers(names) => {
                pr.open()
                    && self.data()["viewerCanUpdate"] == true
                    && !names.is_empty()
                    && names.len() <= 25
            }
            Mutation::Review(verdict, body, comments) => {
                pr.open()
                    && (*verdict == Verdict::Comment || pr.access.review)
                    && (!body.trim().is_empty()
                        || !comments.is_empty()
                        || *verdict == Verdict::Approve)
                    && comments.len() <= 50
                    && comments.iter().all(|line| {
                        !line.path.is_empty()
                            && !line.body.trim().is_empty()
                            && line.line > 0
                            && line.line <= i32::MAX as u32
                            && line
                                .start
                                .is_none_or(|start| start > 0 && start < line.line)
                    })
            }
            Mutation::Rerun(jobs) => {
                pr.open()
                    && !jobs.is_empty()
                    && jobs.len() <= 5
                    && jobs
                        .iter()
                        .all(|job| (0..pr.checks.len()).any(|index| self.job(index) == Ok(*job)))
            }
        };
        if valid {
            Ok(())
        } else {
            Err("GitHub does not allow this change for the selected pull request.".into())
        }
    }

    // A workflow accepts one rerun at a time. Request a run's failed jobs only
    // when GitHub confirms the complete set matches the approved job IDs.
    fn reruns(&self, jobs: &[u64]) -> Result<Vec<(String, usize)>, String> {
        let repo = self.reader.repository();
        let contexts =
            &self.data()["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
        let mut runs: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        for check in super::nodes(contexts)? {
            if let Ok((run, job)) = super::inspection::workflow_job(repo, check)
                && jobs.contains(&job)
                && check["status"] == "COMPLETED"
            {
                runs.entry(run).or_default().insert(job);
            }
        }
        if runs.values().map(BTreeSet::len).sum::<usize>() != jobs.len() {
            return Err(STALE.into());
        }
        let root = format!("repos/{repo}/actions");
        let mut paths = Vec::new();
        for (run, selected) in runs {
            if selected.len() == 1 {
                let id = selected.first().ok_or(INVALID)?;
                paths.push((format!("{root}/jobs/{id}/rerun"), 1));
                continue;
            }
            self.reader.verify()?;
            let workflow = format!("{root}/runs/{run}");
            let data = self
                .reader
                .cli
                .api(&format!("{workflow}/jobs?filter=latest&per_page=100"), &[])?;
            let jobs = data["jobs"].as_array().ok_or(INVALID)?;
            let mut failed = BTreeSet::new();
            for job in jobs {
                let conclusion = job["conclusion"].as_str().ok_or(STALE)?;
                if matches!(
                    conclusion,
                    "failure" | "cancelled" | "timed_out" | "startup_failure"
                ) {
                    failed.insert(job["id"].as_u64().ok_or(INVALID)?);
                }
            }
            if data["total_count"] != jobs.len() || failed != selected {
                return Err("GitHub could not verify the full set of failed jobs. Choose one check by name.".into());
            }
            paths.push((format!("{workflow}/rerun-failed-jobs"), selected.len()));
        }
        Ok(paths)
    }

    pub fn send(&self, approval: Approval, mut active: impl FnMut() -> bool) -> Result<(), String> {
        let current = self.detail()?;
        let old = &approval.pull;
        if current.id != old.id
            || current.url != old.url
            || current.head != old.head
            || current.base != old.base
            || current.base_oid != old.base_oid
            || current.stage != old.stage
            || current.access.viewer != old.access.viewer
            || matches!(approval.action, Mutation::Change(Action::Merge(_)))
                && current.access.merge != old.access.merge
            || current.title != old.title
            || current.description != old.description
            || self.data()["updatedAt"].as_str() != approval.updated.as_deref()
        {
            return Err(STALE.into());
        }
        self.validate(&current, &approval.action)?;
        self.reader.verify()?;
        if !active() {
            return Err(STALE.into());
        }
        let gh = &self.reader.cli;
        let repo = self.reader.repository();
        let issue = format!("repos/{repo}/issues/{}", current.number);
        match &approval.action {
            Mutation::Change(action) => gh.apply_verified(repo, &current, action),
            Mutation::Join(join) => self
                .reader
                .join_stack(join, current.number, active)
                .map(|_| ()),
            Mutation::Comment(body) => {
                gh.api(
                    &format!("{issue}/comments"),
                    &["-X", "POST", "-f", &format!("body={body}")],
                )?;
                Ok(())
            }
            Mutation::Edit { title, body } => {
                let mut args = vec!["id=".to_string() + &current.id];
                if let Some(title) = title {
                    args.push(format!("title={title}"));
                }
                if let Some(body) = body {
                    args.push(format!("body={body}"));
                }
                let values: Vec<_> = args.iter().filter_map(|v| v.split_once('=')).collect();
                let result = gh.mutate(
                    "updatePullRequest",
                    "$id:ID!,$title:String,$body:String",
                    "pullRequestId:$id,title:$title,body:$body",
                    "pullRequest{id}",
                    &values,
                )?;
                if result["pullRequest"]["id"] != current.id {
                    return Err(INVALID.into());
                }
                Ok(())
            }
            Mutation::Labels(labels) => {
                let fields = labels
                    .iter()
                    .map(|s| format!("labels[]={s}"))
                    .collect::<Vec<_>>();
                gh.post(&format!("{issue}/labels"), &fields)
            }
            Mutation::RemoveLabel(label) => {
                let name: String = url::form_urlencoded::byte_serialize(label.as_bytes()).collect();
                gh.api(
                    &format!("{issue}/labels/{}", name.replace('+', "%20")),
                    &["-X", "DELETE"],
                )?;
                Ok(())
            }
            Mutation::Reviewers(names) => {
                let mut fields = Vec::new();
                for reviewer in names {
                    if let Some((owner, team)) = reviewer.split_once('/') {
                        if !repo
                            .split_once('/')
                            .is_some_and(|(org, _)| org.eq_ignore_ascii_case(owner))
                            || team.is_empty()
                            || team.contains('/')
                        {
                            return Err("Choose a team from this organization.".into());
                        }
                        fields.push(format!("team_reviewers[]={team}"));
                    } else {
                        fields.push(format!("reviewers[]={reviewer}"));
                    }
                }
                gh.post(
                    &format!("repos/{repo}/pulls/{}/requested_reviewers", current.number),
                    &fields,
                )
            }
            Mutation::Review(verdict, body, comments) => {
                gh.review(&current, *verdict, body, comments)
            }
            Mutation::Rerun(jobs) => {
                let mut acknowledged = 0;
                for (path, count) in self.reruns(jobs)? {
                    if !active() || self.reader.verify().is_err() {
                        return Err(format!(
                            "GitHub acknowledged {acknowledged} job reruns. The request has expired."
                        ));
                    }
                    if let Err(error) = gh.post(&path, &[]) {
                        return Err(format!(
                            "GitHub acknowledged {acknowledged} job reruns. Check the run before retrying. {error}"
                        ));
                    }
                    acknowledged += count;
                }
                Ok(())
            }
        }
    }
}

impl Gh {
    fn post(&self, path: &str, fields: &[String]) -> Result<(), String> {
        let mut command = self.command();
        command.args(["api", path, "--hostname", "github.com", "-X", "POST"]);
        for arg in fields {
            command.args(["-f", arg]);
        }
        let output = bounded(&mut command, "GitHub CLI", Duration::from_secs(15))?;
        if output.status.success() {
            Ok(())
        } else {
            Err("GitHub did not confirm the change. Refresh before retrying.".into())
        }
    }

    fn review(
        &self,
        pr: &Pull,
        verdict: Verdict,
        body: &str,
        comments: &[LineComment],
    ) -> Result<(), String> {
        let event = match verdict {
            Verdict::Approve => "APPROVE",
            Verdict::Comment => "COMMENT",
            Verdict::RequestChanges => "REQUEST_CHANGES",
        };
        let mut variables =
            String::from("$id:ID!,$head:GitObjectID!,$body:String!,$event:PullRequestReviewEvent!");
        let mut input =
            String::from("pullRequestId:$id,commitOID:$head,event:$event,body:$body,threads:[");
        let mut args = vec![
            format!("id={}", pr.id),
            format!("head={}", pr.head),
            format!("body={body}"),
            format!("event={event}"),
        ];
        for (i, note) in comments.iter().enumerate() {
            let side = if note.before { "LEFT" } else { "RIGHT" };
            let _ = write!(variables, ",$path{i}:String!,$text{i}:String!");
            let _ = write!(
                input,
                "{{path:$path{i},line:{},side:{side},body:$text{i}",
                note.line
            );
            if let Some(start) = note.start {
                let _ = write!(input, ",startLine:{start},startSide:{side}");
            }
            input.push('}');
            args.push(format!("path{i}={}", note.path));
            args.push(format!("text{i}={}", note.body));
        }
        input.push(']');
        let values: Vec<_> = args.iter().filter_map(|v| v.split_once('=')).collect();
        let result = self.mutate(
            "addPullRequestReview",
            &variables,
            &input,
            "pullRequestReview{id}",
            &values,
        )?;
        if result["pullRequestReview"]["id"].is_string() {
            Ok(())
        } else {
            Err(INVALID.into())
        }
    }
}
