//! What became of the threads' branches on GitHub, for a list of all of them.
use super::{Gh, INVALID, ORIGIN, nodes, repository, string};
use crate::git::command::text;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsStr,
    fmt::Write as _,
    path::Path,
};

/// As many branches as one question names. The newest threads come first.
const MOST: usize = 40;
/// As many failed checks as a sentence can hold.
const NAMED: usize = 5;

/// The pull request of a thread, as far as a list has room for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub stage: Stage,
    pub checks: Checks,
    /// The newest commit in it.
    pub head: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Draft,
    Open,
    Merged,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Checks {
    /// The repository has none.
    None,
    Running,
    Passed,
    /// The names of the first few.
    Failed(Vec<String>),
}

impl PullRequest {
    /// Somebody can still do something about it on GitHub.
    pub fn open(&self) -> bool {
        matches!(self.stage, Stage::Draft | Stage::Open)
    }
}

/// A branch, and whether it is known to have a pull request that is open.
pub type Asked = (String, bool);

/// Asks for the newest pull request of each branch that was ever pushed. The answer has
/// only the branches that it asked about, and it asks nobody if there are none. Slow, and
/// it needs the network.
pub fn requests(
    project: &Path,
    branches: &[Asked],
) -> Result<BTreeMap<String, Option<PullRequest>>, String> {
    let pushed = pushed(project, branches);
    if pushed.is_empty() {
        return Ok(BTreeMap::new());
    }
    Gh::find()?.requests(project, &pushed)
}

/// Git notes a branch of the remote as it pushes one, whoever starts it. It can forget
/// one that GitHub deleted after a merge, which is news about an open pull request.
pub(super) fn pushed(project: &Path, branches: &[Asked]) -> Vec<String> {
    let list = [
        "for-each-ref",
        "--format=%(refname:lstrip=3)",
        "refs/remotes/origin",
    ];
    let there = text(project, &list.map(OsStr::new)).unwrap_or_default();
    let there: HashSet<_> = there.lines().collect();
    let pushed = branches
        .iter()
        .filter(|(name, known)| *known || there.contains(name.as_str()));
    let names = pushed.map(|(name, _)| name.clone());
    names.take(MOST).collect()
}

/// Names go in as variables, and never into the text of the question.
fn query(branches: usize) -> String {
    let mut head = String::from("query($owner:String!,$name:String!");
    let mut body = String::new();
    for i in 0..branches {
        let _ = write!(head, ",$b{i}:String!");
        let _ = write!(
            body,
            "b{i}:pullRequests(headRefName:$b{i},first:5,orderBy:{{field:CREATED_AT,direction:DESC}}){{...pulls}} "
        );
    }
    format!(
        "{head}){{repository(owner:$owner,name:$name){{nameWithOwner {body}}}}}
fragment pulls on PullRequestConnection {{ nodes {{
  number state isDraft headRefOid headRepository {{ nameWithOwner }}
  commits(last:1) {{ nodes {{ commit {{ statusCheckRollup {{ state contexts(first:50) {{ nodes {{
    ... on CheckRun {{ name conclusion }}
    ... on StatusContext {{ context state }}
  }} }} }} }} }} }}
}} }}"
    )
}

impl Gh {
    pub(super) fn requests(
        &self,
        project: &Path,
        branches: &[String],
    ) -> Result<BTreeMap<String, Option<PullRequest>>, String> {
        let origin = ["remote", "get-url", "--all", "origin"].map(OsStr::new);
        let repo = repository(&text(project, &origin).map_err(|_| ORIGIN)?)?;
        let (owner, name) = repo.split_once('/').ok_or(ORIGIN)?;
        let mut args = vec![
            format!("query={}", query(branches.len())),
            format!("owner={owner}"),
            format!("name={name}"),
        ];
        let named = branches.iter().enumerate();
        args.extend(named.map(|(i, branch)| format!("b{i}={branch}")));
        let args: Vec<_> = args.iter().flat_map(|arg| ["-f", arg]).collect();
        let response = self.api("graphql", &args)?;
        let there = &response["data"]["repository"];
        if !response["errors"].is_null()
            || !string(&there["nameWithOwner"])?.eq_ignore_ascii_case(&repo)
        {
            return Err(INVALID.into());
        }
        let mut found = BTreeMap::new();
        for (i, branch) in branches.iter().enumerate() {
            let own = |pr: &&Value| {
                // A fork can have a branch of the same name.
                let from = pr["headRepository"]["nameWithOwner"].as_str();
                from.is_some_and(|from| from.eq_ignore_ascii_case(&repo))
            };
            let list = nodes(&there[format!("b{i}")])?;
            let mut own: Vec<_> = list.iter().filter(own).collect();
            // An open one says more than one that was closed after it.
            own.sort_by_key(|pr| pr["state"] != "OPEN");
            let newest = own.first().map(|pr| request(pr)).transpose()?;
            found.insert(branch.clone(), newest);
        }
        Ok(found)
    }
}

fn request(pr: &Value) -> Result<PullRequest, String> {
    Ok(PullRequest {
        number: pr["number"].as_u64().ok_or(INVALID)?,
        stage: match string(&pr["state"])? {
            "MERGED" => Stage::Merged,
            "CLOSED" => Stage::Closed,
            _ if pr["isDraft"] == true => Stage::Draft,
            _ => Stage::Open,
        },
        checks: checks(&pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"])?,
        head: string(&pr["headRefOid"])?.to_owned(),
    })
}

fn checks(rollup: &Value) -> Result<Checks, String> {
    if rollup.is_null() {
        return Ok(Checks::None);
    }
    Ok(match string(&rollup["state"])? {
        "SUCCESS" => Checks::Passed,
        "PENDING" | "EXPECTED" => Checks::Running,
        _ => {
            let failed = |check: &&Value| {
                let said = check["conclusion"].as_str().or(check["state"].as_str());
                let said = said.unwrap_or_default();
                !matches!(
                    said,
                    "" | "SUCCESS" | "NEUTRAL" | "SKIPPED" | "PENDING" | "EXPECTED"
                )
            };
            let failed = nodes(&rollup["contexts"])?.iter().filter(failed);
            let names = failed.filter_map(|check| {
                let name = check["name"].as_str().or(check["context"].as_str())?;
                Some(name.to_owned())
            });
            Checks::Failed(names.take(NAMED).collect())
        }
    })
}
