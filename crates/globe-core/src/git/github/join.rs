//! A stack can grow only from its tip. Discover and review every intervening PR
//! before sending one ordered list of PR numbers to GitHub.
use super::stack::{MAX_LAYERS, revision};
use super::{INVALID, Reader, STALE, Snapshot, Stack, Stage, merge, nodes, stage, string};
use serde_json::Value;
use std::collections::BTreeSet;

const BASE: &str = r#"query StackBase($owner:String!, $name:String!, $branch:String!) {
  viewer { login }
  repository(owner:$owner, name:$name) {
    nameWithOwner viewerPermission defaultBranchRef { name }
    pullRequests(headRefName:$branch, states:[OPEN], first:5) {
      pageInfo { hasNextPage }
      nodes {
        id number headRefName headRefOid baseRefName baseRefOid state isDraft
        headRepository { nameWithOwner } ...MergeDetails
      }
    }
  }
}"#;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Parent {
    id: String,
    number: u64,
    branch: String,
    head: String,
    base: String,
    base_oid: String,
    stage: Stage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StackJoin {
    repo: String,
    viewer: String,
    branch: String,
    head: String,
    base: String,
    target: Option<(u64, String, Stage)>,
    existing: Option<Stack>,
    parents: Vec<Parent>,
}

pub struct Joined {
    pub number: u64,
    pub url: String,
    pub numbers: Vec<u64>,
}

fn local(pr: &Value, repo: &str) -> bool {
    pr["headRepository"]["nameWithOwner"]
        .as_str()
        .is_some_and(|r| r.eq_ignore_ascii_case(repo))
}

fn writable(repo: &Value) -> bool {
    matches!(
        repo["viewerPermission"].as_str(),
        Some("WRITE" | "MAINTAIN" | "ADMIN")
    )
}

fn scheduled(pr: &Value) -> bool {
    !pr["stackAuto"].is_null() || !pr["autoMergeRequest"].is_null() || pr["isInMergeQueue"] == true
}

pub(super) fn eligible(pr: &Value, repo: &Value) -> bool {
    writable(repo)
        && pr["viewerCanUpdate"] == true
        && pr["stack"].is_null()
        && !scheduled(pr)
        && pr["baseRefName"] != repo["defaultBranchRef"]["name"]
        && repo["nameWithOwner"].as_str().is_some_and(|r| local(pr, r))
}

impl StackJoin {
    pub(super) fn applies_to(&self, pr: &super::Pull) -> bool {
        pr.access.can_stack
            && self.target.as_ref().is_some_and(|(number, id, stage)| {
                *number == pr.number && id == &pr.id && *stage == pr.stage
            })
            && self.head == pr.head
            && self.base == pr.base
            && self.viewer == pr.access.viewer
    }

    pub fn description(&self) -> String {
        let mut text = match &self.existing {
            Some(stack) => format!("Append to stack #{} into {}.", stack.number, stack.base),
            None => "Create a GitHub stack from these pull requests.".to_owned(),
        };
        for (number, branch, head) in self.below() {
            text.push_str(&format!("\n#{number} {branch} at {head}"));
        }
        text.push_str(&format!(
            "\nAdd {} at {} on top. No branches will be rewritten or merged.",
            self.branch, self.head
        ));
        text
    }

    fn below(&self) -> impl Iterator<Item = (u64, &str, &str)> {
        self.existing
            .iter()
            .flat_map(|stack| {
                stack
                    .layers
                    .iter()
                    .map(|l| (l.number, l.branch.as_str(), l.head.as_str()))
            })
            .chain(
                self.parents
                    .iter()
                    .map(|p| (p.number, p.branch.as_str(), p.head.as_str())),
            )
    }
}

impl Reader {
    pub fn stack_join(&self, snapshot: &Snapshot, base: &str) -> Result<StackJoin, String> {
        if snapshot.repo != self.repository() || base.is_empty() || base == snapshot.branch {
            return Err(STALE.into());
        }
        let target = snapshot.pr.as_ref().filter(|p| p.open());
        if target
            .is_some_and(|pr| !pr.access.can_stack || pr.base != base || pr.head != snapshot.head)
        {
            return Err(
                "This branch cannot join a stack. Check its head, base and permissions.".into(),
            );
        }
        let mut join = StackJoin {
            repo: snapshot.repo.clone(),
            viewer: snapshot.viewer.clone(),
            branch: snapshot.branch.clone(),
            head: snapshot.head.clone(),
            base: base.into(),
            target: target.map(|pr| (pr.number, pr.id.clone(), pr.stage)),
            existing: None,
            parents: Vec::new(),
        };
        let mut seen = BTreeSet::from([join.branch.clone()]);
        let mut branch = base.to_owned();
        let mut expected = target.map(|pr| pr.base_oid.clone());
        while seen.len() <= MAX_LAYERS && seen.insert(branch.clone()) {
            let result = self.query(
                &format!("{BASE}{}", merge::FIELDS),
                &["-f", &format!("branch={branch}")],
            )?;
            let repo = &result["data"]["repository"];
            if result["data"]["viewer"]["login"] != join.viewer || !writable(repo) {
                return Err(STALE.into());
            }
            let default = string(&repo["defaultBranchRef"]["name"])?;
            if branch == default {
                break;
            }
            let list = &repo["pullRequests"];
            let mut candidates = nodes(list)?.iter().filter(|row| local(row, &join.repo));
            let first = candidates.next();
            if candidates.next().is_some() || list["pageInfo"]["hasNextPage"] != false {
                return Err("Multiple pull requests share the base branch.".into());
            }
            let Some(pr) = first else {
                break;
            };
            let head = revision(&pr["headRefOid"]).ok_or(INVALID)?;
            if pr["headRefName"] != branch
                || pr["state"] != "OPEN"
                || scheduled(pr)
                || expected.as_deref().is_some_and(|oid| oid != head)
            {
                return Err(STALE.into());
            }
            if !pr["stack"].is_null() {
                let stack = Stack::read(pr, &join.repo).ok_or(INVALID)?;
                if stack.position != stack.layers.len() {
                    return Err("The base pull request already has a layer above it.".into());
                }
                join.existing = Some(stack);
                break;
            }
            let parent = Parent {
                id: string(&pr["id"])?.into(),
                number: pr["number"].as_u64().filter(|n| *n > 0).ok_or(INVALID)?,
                branch,
                head,
                base: string(&pr["baseRefName"])?.into(),
                base_oid: revision(&pr["baseRefOid"]).ok_or(INVALID)?,
                stage: stage(pr)?,
            };
            expected = Some(parent.base_oid.clone());
            branch = parent.base.clone();
            if seen.contains(&branch) || seen.len() > MAX_LAYERS {
                return Err(INVALID.into());
            }
            join.parents.push(parent);
            if branch == default {
                break;
            }
        }
        join.parents.reverse();
        let count = join.below().count();
        if count == 0 {
            return Err("Choose a base branch with an open pull request.".into());
        }
        if count >= MAX_LAYERS
            || join
                .below()
                .any(|(n, b, _)| b == join.branch || target.is_some_and(|pr| pr.number == n))
        {
            return Err("The stack is too large or has a cycle.".into());
        }
        Ok(join)
    }

    pub fn join_stack(
        &self,
        approved: &StackJoin,
        number: u64,
        mut active: impl FnMut() -> bool,
    ) -> Result<Joined, String> {
        if !active() || self.repository() != approved.repo {
            return Err(STALE.into());
        }
        let snapshot = self.snapshot(number)?;
        let fresh = self.stack_join(&snapshot, &approved.base)?;
        let mut expected = approved.clone();
        if expected.target.is_none() {
            expected.target = fresh.target.clone();
        }
        if fresh != expected || fresh.target.is_none() {
            return Err(STALE.into());
        }
        let latest = self.reviewed(&snapshot)?.detail()?;
        if !fresh.applies_to(&latest) || !active() {
            return Err(STALE.into());
        }
        let mut path = format!("repos/{}/stacks", fresh.repo);
        if let Some(stack) = &fresh.existing {
            path.push_str(&format!("/{}/add", stack.number));
        }
        let fields: Vec<_> = fresh
            .parents
            .iter()
            .map(|p| p.number)
            .chain([number])
            .map(|n| format!("pull_requests[]={n}"))
            .collect();
        let mut args = vec!["-X", "POST"];
        args.extend(fields.iter().flat_map(|v| ["-F", v.as_str()]));
        let result = self.cli.api(&path, &args)?;
        let id = result["number"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or(INVALID)?;
        let layers = result["pull_requests"].as_array().ok_or(INVALID)?;
        let members: Vec<_> = fresh
            .below()
            .chain([(number, fresh.branch.as_str(), fresh.head.as_str())])
            .collect();
        if fresh.existing.as_ref().is_some_and(|s| s.number != id)
            || layers.len() != members.len()
            || members.iter().zip(layers).any(|((n, b, sha), item)| {
                item["number"] != *n
                    || item["head"]["ref"] != *b
                    || item["head"]["sha"].as_str().is_some_and(|s| s != *sha)
            })
        {
            return Err(INVALID.into());
        }
        Ok(Joined {
            number: id,
            url: format!("https://github.com/{}/stack/{id}", fresh.repo),
            numbers: members.into_iter().map(|m| m.0).collect(),
        })
    }
}
