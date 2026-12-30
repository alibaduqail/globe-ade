//! Browse the verified origin without changing the checked-out branch.
use super::{
    Action, Gh, INVALID, Inspection, Mutation, Reader, STALE, Snapshot, Stage, nodes, stage, string,
};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Filter {
    #[default]
    Open,
    Reviewing,
    Authored,
    Closed,
    Merged,
    All,
}

pub struct Match {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub branch: String,
    pub base: String,
    pub stage: Stage,
    pub checks: Option<String>,
}

pub struct Matches {
    pub repository: String,
    pub items: Vec<Match>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Metadata {
    pub edit: bool,
    pub label: bool,
    pub updated: Option<String>,
    pub labels: Vec<String>,
    pub reviewers: Vec<String>,
}

impl Metadata {
    pub(super) fn read(pr: &Value) -> Self {
        let labels = pr["labels"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["name"].as_str().map(str::to_owned))
            .collect();
        let reviewers = pr["reviewRequests"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let who = &item["requestedReviewer"];
                if let Some(login) = who["login"].as_str() {
                    return Some(login.to_string());
                }
                Some(format!(
                    "{}/{}",
                    who["organization"]["login"].as_str()?,
                    who["slug"].as_str()?
                ))
            })
            .collect();
        Self {
            edit: pr["viewerCanUpdate"] == true,
            label: pr["viewerCanLabel"] == true,
            updated: pr["updatedAt"].as_str().map(str::to_owned),
            labels,
            reviewers,
        }
    }
}

const SEARCH: &str = r#"query SearchPulls($owner:String!,$name:String!,$terms:String!,$after:String){
    repository(owner:$owner,name:$name){nameWithOwner}
    search(type:ISSUE, query:$terms, first:30, after:$after){
        pageInfo { hasNextPage endCursor }
        nodes { ... on PullRequest {
            number title state isDraft author { login } headRefName baseRefName repository { nameWithOwner }
            commits(last:1){nodes{commit{statusCheckRollup{state}}}}
        } }
    }
}"#;

impl Reader {
    pub fn search(
        &self,
        filter: Filter,
        query: &str,
        cursor: Option<&str>,
    ) -> Result<Matches, String> {
        let query = query.trim();
        if query.len() > 200
            || query.contains([':', '"', '\\'])
            || query.chars().any(char::is_control)
            || cursor
                .is_some_and(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
        {
            return Err("Use a search phrase up to 200 bytes or a pull request number.".into());
        }
        let scope = match filter {
            Filter::Open => "is:open",
            Filter::Reviewing => "is:open review-requested:@me",
            Filter::Authored => "author:@me",
            Filter::Closed => "is:closed is:unmerged",
            Filter::Merged => "is:merged",
            Filter::All => "",
        };
        let mut terms = format!(
            "terms=repo:{} is:pr {scope} sort:updated-desc",
            self.repository()
        );
        if !query.is_empty() {
            terms.push_str(&format!(" \"{query}\""));
        }
        let after = format!("after={}", cursor.unwrap_or_default());
        let mut fields = vec!["-f", &terms];
        if cursor.is_some() {
            fields.extend(["-f", &after]);
        }
        let result = self.query(SEARCH, &fields)?;
        let search = &result["data"]["search"];
        let page = &search["pageInfo"];
        let next = if page["hasNextPage"].as_bool().ok_or(INVALID)? {
            let value = string(&page["endCursor"])?;
            if value.is_empty() || value.len() > 512 || Some(value) == cursor {
                return Err(INVALID.into());
            }
            Some(value.to_owned())
        } else {
            None
        };
        let mut items = Vec::new();
        for row in nodes(search)? {
            if items.len() >= 30
                || !string(&row["repository"]["nameWithOwner"])?
                    .eq_ignore_ascii_case(self.repository())
            {
                return Err(INVALID.into());
            }
            items.push(Match {
                number: row["number"]
                    .as_u64()
                    .filter(|n| *n > 0 && *n <= i32::MAX as u64)
                    .ok_or(INVALID)?,
                title: string(&row["title"])?.into(),
                author: row["author"]["login"].as_str().unwrap_or("deleted").into(),
                branch: string(&row["headRefName"])?.into(),
                base: string(&row["baseRefName"])?.into(),
                stage: stage(row)?,
                checks: row["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"]
                    .as_str()
                    .map(str::to_owned),
            });
        }
        Ok(Matches {
            repository: self.repository().into(),
            items,
            next,
        })
    }

    pub fn snapshot(&self, number: u64) -> Result<Snapshot, String> {
        let inspection = self.pull(Some(number), true)?;
        let pr = inspection.detail()?;
        Ok(Snapshot {
            repo: self.repository().into(),
            viewer: pr.access.viewer.clone(),
            default_branch: None,
            head: pr.head.clone(),
            branch: string(&inspection.data()["headRefName"])?.into(),
            pr: Some(pr),
        })
    }

    pub fn reviewed(&self, snapshot: &Snapshot) -> Result<Inspection<'_>, String> {
        let expected = snapshot.pr.as_ref().ok_or(STALE)?;
        if snapshot.repo != self.repository() {
            return Err(STALE.into());
        }
        let inspection = self.pull(Some(expected.number), true)?;
        let now = inspection.detail()?;
        if snapshot.viewer != now.access.viewer || expected.access.viewer != now.access.viewer {
            return Err(super::ACCOUNT_CHANGED.into());
        }
        if expected.id != now.id
            || expected.head != now.head
            || expected.base != now.base
            || expected.base_oid != now.base_oid
            || expected.access.merge != now.access.merge
            || expected.stage != now.stage
            || expected.title != now.title
            || expected.description != now.description
            || expected.metadata != now.metadata
            || inspection.data()["headRefName"] != snapshot.branch
        {
            return Err(STALE.into());
        }
        Ok(inspection)
    }

    pub fn update(
        &self,
        snapshot: &Snapshot,
        change: Mutation,
        checkout: bool,
    ) -> Result<(), String> {
        let inspection = self.reviewed(snapshot)?;
        if checkout {
            let current = super::local(&self.workspace)?;
            if current.head != snapshot.head
                || current.branch != snapshot.branch
                || current.repo != snapshot.repo
            {
                return Err(STALE.into());
            }
        }
        if let Mutation::Change(action @ Action::Inline(line, _)) = &change {
            let files = inspection.files(line.page)?;
            Gh::check_line(line, &files)?;
            let current = self.reviewed(snapshot)?.detail()?;
            return self.cli.apply_verified(self.repository(), &current, action);
        }
        let approval = inspection.approval(change)?;
        inspection.send(approval, || true)
    }
}

impl Inspection<'_> {
    pub fn job_log(&self, id: u64) -> Result<String, String> {
        let index =
            nodes(&self.data()["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"])?
                .iter()
                .enumerate()
                .find_map(|(i, _)| (self.job(i) == Ok(id)).then_some(i))
                .ok_or(STALE)?;
        self.log(index)
    }
}
