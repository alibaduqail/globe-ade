//! A team shares PR status. Each mutation uses the local checkout and GitHub account.
use super::{
    Action, Checks, INVALID, Inspection, MergePlan, Mutation, Reader, STALE, Stage, Workspace,
    pull_url, requests, stage, string,
};
use crate::collab::Pull;
use std::path::Path;

pub fn lookup(project: &Path, number: u64) -> Result<Pull, String> {
    let reader = Reader::open(&Workspace::Project(project.to_owned()), None)?;
    channel(&reader, number)
}

fn channel(reader: &Reader, number: u64) -> Result<Pull, String> {
    let inspection = reader.pull(Some(number), false)?;
    let pr = inspection.data();
    let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    let checks = match requests::checks(rollup)? {
        Checks::None => "No checks".into(),
        Checks::Running => "Checks running".into(),
        Checks::Passed => "Checks passed".into(),
        Checks::Failed(names) if names.is_empty() => "Checks failed".into(),
        Checks::Failed(names) => format!("Failed: {}", names.join(", ")),
    };
    Ok(Pull {
        number,
        title: string(&pr["title"])?.into(),
        author: pr["author"]["login"].as_str().unwrap_or("deleted").into(),
        head: string(&pr["headRefOid"])?.into(),
        base: string(&pr["baseRefName"])?.into(),
        url: pull_url(reader.repository(), pr)?,
        status: format!("{:?}", stage(pr)?),
        checks,
        can_merge: ready(&inspection),
        can_rerun: !failed_jobs(&inspection).is_empty(),
    })
}

fn local(project: &Path, repo: &str) -> Result<Reader, String> {
    Reader::open(&Workspace::Project(project.to_owned()), Some(repo))
}

pub fn create(
    project: &Path,
    repo: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<u64, String> {
    let reader = local(project, repo)?;
    let opening = reader.opening()?;
    if !opening.pushed {
        return Err("Push this branch to origin before creating a pull request.".into());
    }
    let url = reader.publish(&opening, base, title, body, false, || true)?;
    url.rsplit_once('/')
        .and_then(|(_, number)| number.parse().ok())
        .filter(|number| (1..=i32::MAX as u64).contains(number))
        .ok_or_else(|| INVALID.into())
}

fn admin<'a>(
    reader: &'a Reader,
    number: u64,
    head: &str,
    base: &str,
) -> Result<Inspection<'a>, String> {
    let inspection = reader.pull(Some(number), true)?;
    if inspection.repository["viewerPermission"] != "ADMIN" {
        return Err("Sign in to GitHub with a repository admin account for this action.".into());
    }
    if inspection.data()["headRefOid"] != head || inspection.data()["baseRefName"] != base {
        return Err(STALE.into());
    }
    Ok(inspection)
}

// Readiness is shared even if the account publishing status only has read access.
fn ready(inspection: &Inspection<'_>) -> bool {
    let pr = inspection.data();
    stage(pr) == Ok(Stage::Open)
        && pr["mergeable"] == "MERGEABLE"
        && super::merge::ready(pr)
        && pr["isInMergeQueue"] == false
        && pr["isMergeQueueEnabled"] == false
        && pr["mergeQueueEntry"].is_null()
        && pr["autoMergeRequest"].is_null()
        && pr["stack"].is_null()
        && pr["stackAuto"].is_null()
        && [
            "mergeCommitAllowed",
            "squashMergeAllowed",
            "rebaseMergeAllowed",
        ]
        .iter()
        .any(|key| inspection.repository[*key] == true)
}

/// Called only after the local admin confirms the displayed commit and base.
pub fn merge(
    project: &Path,
    repo: &str,
    number: u64,
    head: &str,
    base: &str,
) -> Result<(), String> {
    merge_reviewed(&local(project, repo)?, number, head, base)
}

fn merge_reviewed(reader: &Reader, number: u64, head: &str, base: &str) -> Result<(), String> {
    let inspection = admin(reader, number, head, base)?;
    if !ready(&inspection) {
        return Err(STALE.into());
    }
    let plan = inspection
        .detail()?
        .access
        .merge
        .plans
        .into_iter()
        .find(|plan| matches!(plan, MergePlan::Now(_)))
        .ok_or(STALE)?;
    let approval = inspection.approval(Mutation::Change(Action::Merge(plan)))?;
    inspection.send(approval, || true)
}

fn failed_jobs(inspection: &Inspection<'_>) -> Vec<u64> {
    let pr = inspection.data();
    let contexts = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
    if pr["state"] != "OPEN" || contexts["pageInfo"]["hasNextPage"] != false {
        return Vec::new();
    }
    let Some(checks) = contexts["nodes"].as_array() else {
        return Vec::new();
    };
    let jobs = checks
        .iter()
        .enumerate()
        .filter(|(_, check)| {
            check["status"] == "COMPLETED"
                && matches!(
                    check["conclusion"].as_str(),
                    Some("FAILURE" | "CANCELLED" | "TIMED_OUT" | "STARTUP_FAILURE")
                )
        })
        .filter_map(|(index, _)| inspection.job(index).ok())
        .collect::<Vec<_>>();
    // The GitHub mutation supports at most five jobs. Never silently rerun a subset.
    if jobs.len() > 5 { Vec::new() } else { jobs }
}

pub fn rerun(project: &Path, repo: &str, pull: &Pull) -> Result<String, String> {
    rerun_failed(&local(project, repo)?, pull)
}

fn rerun_failed(reader: &Reader, pull: &Pull) -> Result<String, String> {
    let number = pull.number;
    let inspection = admin(reader, number, &pull.head, &pull.base)?;
    let jobs = failed_jobs(&inspection);
    if jobs.is_empty() {
        return Err("Select a PR with one to five failed GitHub Actions jobs.".into());
    }
    let approval = inspection.approval(Mutation::Rerun(jobs))?;
    inspection.send(approval, || true)?;
    Ok(format!(
        "GitHub accepted the rerun of failed checks on PR #{number}."
    ))
}

#[cfg(test)]
mod tests;
