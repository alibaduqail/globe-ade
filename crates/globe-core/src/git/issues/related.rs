//! A bounded sample from the issue's own tracker. We never dereference a cited URL.
use super::*;
use serde_json::json;

const QUERY: &str = r#"query IssueLinks($owner:String!,$name:String!,$number:Int!) {
  repository(owner:$owner,name:$name) {
    nameWithOwner
    issue(number:$number) {
      number
      closing: closedByPullRequestsReferences(first:20,includeClosedPrs:true) {
        pageInfo { hasNextPage } nodes { number title url state }
      }
      cited: timelineItems(last:50,itemTypes:[CROSS_REFERENCED_EVENT]) {
        pageInfo { hasPreviousPage }
        nodes { ... on CrossReferencedEvent {
          source { __typename ... on PullRequest { number title url state } }
        } }
      }
    }
  }
}"#;

pub struct RelatedPull {
    pub url: String,
    pub title: String,
    pub state: &'static str,
    pub closes: bool,
}

#[derive(Default)]
pub struct Related {
    pub pulls: Vec<RelatedPull>,
    pub truncated: bool,
}

impl Related {
    fn add(&mut self, host: Host, item: &Value, closes: bool) -> Option<()> {
        let (path, id, link) = match host {
            Host::GitHub => ("pull", "number", "url"),
            Host::GitLab => ("-/merge_requests", "iid", "web_url"),
            _ => ("pulls", "number", "html_url"),
        };
        let number = item[id]
            .as_u64()
            .filter(|n| (1..=i32::MAX as u64).contains(n))?;
        let url = item[link].as_str()?;
        let repo = url
            .strip_prefix(&format!("https://{}/", host.domain()))?
            .strip_suffix(&format!("/{path}/{number}"))?;
        if !host.valid_repository(repo)
            || self.pulls.iter().any(|p| p.url.eq_ignore_ascii_case(url))
        {
            return None;
        }
        if self.pulls.len() >= 25 {
            self.truncated = true;
            return None;
        }
        let title = item["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 4096)?;
        let state = match item["state"].as_str()? {
            "MERGED" | "merged" => "merged",
            _ if item["pull_request"]["merged"] == true => "merged",
            "CLOSED" | "closed" => "closed",
            "OPEN" | "open" | "opened" | "locked" => "open",
            _ => return None,
        };
        self.pulls.push(RelatedPull {
            url: url.into(),
            title: title.into(),
            state,
            closes,
        });
        Some(())
    }
}

impl Requests<'_> {
    pub(super) fn related(&self, number: u64) -> Option<Related> {
        let target = self.client.target();
        let host = target.host;
        let path = format!("{}/issues/{number}", target.path());
        let mut links = Related::default();
        match host {
            Host::GitHub => {
                let (owner, name) = target.repository.split_once('/')?;
                let body =
                    json!({"query":QUERY,"variables":{"owner":owner,"name":name,"number":number}});
                let data = self.api("POST", "graphql", Some(&body)).ok()?;
                let repo = &data["data"]["repository"];
                let issue = &repo["issue"];
                if !data["errors"].is_null()
                    || !repo["nameWithOwner"]
                        .as_str()?
                        .eq_ignore_ascii_case(&target.repository)
                    || issue["number"] != number
                {
                    return None;
                }
                let closing = &issue["closing"];
                let cited = &issue["cited"];
                links.truncated = closing["pageInfo"]["hasNextPage"] == true
                    || cited["pageInfo"]["hasPreviousPage"] == true;
                for item in closing["nodes"].as_array()?.iter().take(20) {
                    links.add(host, item, true);
                }
                for row in cited["nodes"].as_array()?.iter().take(50) {
                    if row["source"]["__typename"] == "PullRequest" {
                        links.add(host, &row["source"], false);
                    }
                }
            }
            Host::GitLab => {
                for (endpoint, closes) in [("closed_by", true), ("related_merge_requests", false)] {
                    let data = self
                        .get(&format!("{path}/{endpoint}?per_page=50&page=1"))
                        .ok()?;
                    let rows = data.as_array()?;
                    links.truncated |= rows.len() >= 50;
                    for item in rows.iter().take(50) {
                        links.add(host, item, closes);
                    }
                }
            }
            _ => {
                let data = self.get(&format!("{path}/timeline?limit=50&page=1")).ok()?;
                let rows = data.as_array()?;
                links.truncated = rows.len() >= 50;
                for row in rows.iter().take(50) {
                    if row["type"] == "pull_ref" && row["ref_issue"]["pull_request"].is_object() {
                        links.add(host, &row["ref_issue"], false);
                    }
                }
            }
        }
        Some(links)
    }
}
