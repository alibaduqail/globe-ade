//! Read a pull request linked by number, including one from a fork of this project.
use super::{Checks, Gh, INVALID, ORIGIN, STALE, Stage, nodes, pull_url, requests, string};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchStatus {
    pub number: u64,
    pub url: String,
    pub head: String,
    pub stage: Stage,
    pub checks: Checks,
    /// GitHub can still be computing the merge base.
    pub mergeable: Option<bool>,
    pub merge_state: String,
    pub in_merge_queue: bool,
    pub queue_state: Option<String>,
    pub feedback_id: Option<String>,
    pub review_decision: Option<String>,
}

pub fn watch_status(project: &Path, number: u64) -> Result<WatchStatus, String> {
    Gh::find()?.watch_status(project, number)
}

const WATCH: &str = r#"query($owner:String!, $name:String!, $number:Int!) {
  viewer { login }
  repository(owner:$owner,name:$name) {
    nameWithOwner
    pullRequest(number:$number) {
      number state isDraft headRefOid mergeable mergeStateStatus reviewDecision
      isInMergeQueue mergeQueueEntry { state }
      commits(last:1) { nodes { commit { statusCheckRollup {
        state contexts(first:100) { nodes {
          ... on CheckRun { name conclusion }
          ... on StatusContext { context state }
        } }
      } } } }
      comments(last:100) { nodes { id author { login } createdAt isMinimized } }
      reviews(last:100) { nodes { id author { login } submittedAt state isMinimized } }
      reviewThreads(last:100) { nodes {
        comments(last:20) { nodes { id author { login } createdAt isMinimized } }
      } }
    }
  }
}"#;

impl Gh {
    pub(super) fn watch_status(&self, project: &Path, number: u64) -> Result<WatchStatus, String> {
        if number == 0 || number > i32::MAX as u64 {
            return Err(INVALID.into());
        }
        let origin = super::origin_name(project)?;
        let (owner, name) = origin.split_once('/').ok_or(ORIGIN)?;
        let result = self.api(
            "graphql",
            &[
                "-f",
                &format!("query={WATCH}"),
                "-f",
                &format!("owner={owner}"),
                "-f",
                &format!("name={name}"),
                "-F",
                &format!("number={number}"),
            ],
        )?;
        if super::origin_name(project)? != origin {
            return Err(STALE.into());
        }
        let repo = &result["data"]["repository"];
        let canonical = string(&repo["nameWithOwner"])?;
        let viewer = super::account::public_login(&result["data"]["viewer"]).ok_or(INVALID)?;
        let pr = &repo["pullRequest"];
        if !result["errors"].is_null()
            || !canonical.eq_ignore_ascii_case(&origin)
            || pr["number"].as_u64() != Some(number)
        {
            return Err(INVALID.into());
        }
        let head = string(&pr["headRefOid"])?;
        if !matches!(head.len(), 40 | 64) || !head.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(INVALID.into());
        }
        let commit = nodes(&pr["commits"])?.first().ok_or(INVALID)?;
        Ok(WatchStatus {
            number,
            url: pull_url(canonical, pr)?,
            head: head.into(),
            stage: super::stage(pr)?,
            checks: requests::checks(&commit["commit"]["statusCheckRollup"])?,
            mergeable: match string(&pr["mergeable"])? {
                "CONFLICTING" => Some(false),
                "MERGEABLE" => Some(true),
                "UNKNOWN" => None,
                _ => return Err(INVALID.into()),
            },
            merge_state: string(&pr["mergeStateStatus"])?.into(),
            in_merge_queue: pr["isInMergeQueue"].as_bool().ok_or(INVALID)?,
            queue_state: pr["mergeQueueEntry"]["state"].as_str().map(str::to_owned),
            feedback_id: feedback(pr, viewer)?,
            review_decision: pr["reviewDecision"].as_str().map(str::to_owned),
        })
    }
}

fn feedback<'a>(pr: &'a Value, viewer: &str) -> Result<Option<String>, String> {
    let mut latest: Option<(jiff::Timestamp, &str)> = None;
    let mut consider = |note: &'a Value, time: &str| -> Result<(), String> {
        if note["isMinimized"] == true
            || note["state"] == "PENDING"
            || note["author"]["login"]
                .as_str()
                .is_none_or(|login| login.eq_ignore_ascii_case(viewer))
        {
            return Ok(());
        }
        let timestamp = string(&note[time])?
            .parse::<jiff::Timestamp>()
            .map_err(|_| INVALID)?;
        let id = string(&note["id"])?;
        if latest.is_none_or(|old| old < (timestamp, id)) {
            latest = Some((timestamp, id));
        }
        Ok(())
    };
    for comment in nodes(&pr["comments"])? {
        consider(comment, "createdAt")?;
    }
    for review in nodes(&pr["reviews"])? {
        consider(review, "submittedAt")?;
    }
    for thread in nodes(&pr["reviewThreads"])? {
        for comment in nodes(&thread["comments"])? {
            consider(comment, "createdAt")?;
        }
    }
    Ok(latest.map(|(_, id)| id.to_owned()))
}
