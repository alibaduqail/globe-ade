use super::clean;
use crate::links::{Item, Kind};
use globe_core::git::{
    Stop,
    issues::{Client, Filter, Involvement, Issue, Sort, State, Target},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Environment {
    Local,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Category {
    Open,
    Closed,
    All,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct List {
    environment_id: Option<Environment>,
    project_id: Option<String>,
    query: Option<String>,
    state: Option<Category>,
    involvement: Option<Involvement>,
    labels: Option<Vec<String>>,
    assignee: Option<String>,
    sort: Option<Sort>,
    limit: Option<usize>,
    cursors: Option<BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Read {
    environment_id: Option<Environment>,
    project_id: Option<String>,
    url: Option<String>,
    key: Option<String>,
    comment_page: Option<u32>,
}

pub(super) fn authorize(requested: Option<&str>, project: &str) -> Result<(), String> {
    if requested.is_some_and(|id| id != project) {
        return Err("Only the current thread's project is available.".into());
    }
    Ok(())
}

fn actor(value: &Option<String>) -> Option<String> {
    value.as_deref().map(|name| clean(name, 320))
}

fn summary(project: &str, target: &Target, issue: &Issue) -> Value {
    let names = |values: &[String]| {
        values
            .iter()
            .map(|name| clean(name, 512))
            .collect::<Vec<_>>()
    };
    json!({
        "projectId":project, "tracker":target.host.tracker(), "host":target.host.domain(),
        "scope":target.repository, "key":issue.number.to_string(), "displayKey":format!("#{}", issue.number),
        "url":issue.url, "title":clean(&issue.title, 4096),
        "state":{"category":issue.state,"name":issue.state.name()},
        "author":actor(&issue.author), "labels":names(&issue.labels), "assignees":names(&issue.assignees),
        "commentCount":issue.comment_count, "updatedAt":clean(&issue.updated_at, 60)
    })
}

impl List {
    pub(super) fn fetch(&self, client: &Client, project: &str) -> Result<Value, String> {
        authorize(self.project_id.as_deref(), project)?;
        let limit = self.limit.unwrap_or(25);
        let target = client.target();
        let scope = format!("{}:{}", target.host.domain(), target.repository);
        let page = match &self.cursors {
            Some(cursors) if !cursors.is_empty() => cursors
                .get(&scope)
                .filter(|_| cursors.len() == 1)
                .and_then(|s| s.strip_prefix(&format!("{limit}:")))
                .and_then(|p| p.parse::<u32>().ok())
                .filter(|p| *p > 1)
                .ok_or("Use nextCursors from the same repository and page size.")?,
            _ => 1,
        };
        let filter = Filter {
            state: match self.state {
                None | Some(Category::Open) => Some(State::Open),
                Some(Category::Closed) => Some(State::Closed),
                Some(Category::All) => None,
            },
            sort: self.sort.unwrap_or_default(),
            involvement: self.involvement.unwrap_or_default(),
            query: self.query.clone().unwrap_or_default(),
            labels: self.labels.clone().unwrap_or_default(),
            assignee: self.assignee.clone().unwrap_or_default(),
        };
        let result = client.list(&filter, page, limit, &Stop::default())?;
        let issues = result
            .issues
            .iter()
            .map(|i| summary(project, target, i))
            .collect::<Vec<_>>();
        let mut next = BTreeMap::new();
        if result.more {
            next.insert(scope, format!("{limit}:{}", page + 1));
        }
        Ok(json!({"issues":issues, "nextCursors":next, "errors":[]}))
    }
}

pub(super) fn resolve(
    target: &Target,
    key: Option<&str>,
    url: Option<&str>,
) -> Result<u64, String> {
    let invalid = "Use this repository's issue URL or numeric key.";
    let mut number = None;
    if let Some(key) = key {
        let digits = key.strip_prefix('#').unwrap_or(key);
        if !digits.bytes().all(|b| b.is_ascii_digit()) || digits.len() > 10 {
            return Err(invalid.into());
        }
        number = Some(digits.parse::<u64>().map_err(|_| invalid)?);
    }
    if let Some(url) = url {
        let item = Item::parse(Kind::Issue, url)?;
        if !target.url(item.number).eq_ignore_ascii_case(&item.url)
            || number.is_some_and(|n| n != item.number)
        {
            return Err(invalid.into());
        }
        number = Some(item.number);
    }
    number
        .filter(|n| (1..=i32::MAX as u64).contains(n))
        .ok_or_else(|| invalid.into())
}

impl Read {
    pub(super) fn fetch(&self, client: &Client, project: &str) -> Result<Value, String> {
        authorize(self.project_id.as_deref(), project)?;
        let target = client.target();
        let number = resolve(target, self.key.as_deref(), self.url.as_deref())?;
        let page = self.comment_page.unwrap_or(1);
        let detail = client.read(number, page, &Stop::default())?;
        let issue = detail.issue;
        let mut value = summary(project, target, &issue);
        value["capabilities"] = json!({"create":true, "edit":false, "comment":true, "labels":true,
            "assignees":true, "internalComments":false, "reactions":false, "templates":false, "linkedPullRequests":true,
            "events":false, "search":true});
        value["states"] =
            json!([{"category":"open","name":"open"},{"category":"closed","name":"closed"}]);
        value["linkedPullRequests"] = Value::Array(detail.related.iter().flat_map(|links| &links.pulls).map(|p| json!({
            "url":p.url, "title":clean(&p.title, 2048), "state":p.state, "closesIssue":p.closes
        })).collect());
        value["linkedPullRequestsTruncated"] =
            json!(detail.related.is_none_or(|links| links.truncated));
        value["createdAt"] = json!(clean(&issue.created_at, 60));
        value["closedAt"] = json!(issue.closed_at.as_deref().map(|date| clean(date, 60)));
        value["body"] = json!(clean(&issue.body, 64 << 10));
        value["bodyTruncated"] = json!(issue.body.len() > 64 << 10);
        value["comments"] = Value::Array(detail.comments.iter().map(|c| json!({
            "id":c.id.to_string(), "author":actor(&c.author), "body":clean(&c.body, 8 << 10),
            "bodyTruncated":c.body.len() > 8 << 10, "createdAt":clean(&c.created_at, 60)
        })).collect());
        value["commentsTruncated"] = json!(detail.more || detail.comments_unavailable);
        value["commentsUnavailable"] = json!(detail.comments_unavailable);
        if detail.more && page < 10_000 {
            value["nextCommentPage"] = json!(page + 1);
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use globe_core::git::Workspace;
    use std::fs;

    #[test]
    fn issue_reads_are_limited_to_the_active_origin_and_strip_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        super::super::tests::repository(&root);
        let exe = root.join("gh");
        globe_testing::script(
            &exe,
            r#"#!/bin/sh
set -eu
if test "$2" = graphql; then
  test "$6" = POST
  grep -q '"query":"query IssueLinks' || exit 1
  printf '%s' '{"data":{"repository":{"nameWithOwner":"acme/app","issue":{"number":42,"closing":{"nodes":[{"number":9,"url":"https://github.com/acme/app/pull/9","title":"Correct typo","state":"OPEN"}]},"cited":{"nodes":[]}}}}}'
  exit 0
fi
test "$6" = GET
dir=${0%/*}
echo "$2" >> "$dir/requests"
item='{"id":7,"number":42,"title":"Settings typo","body":"Setings\nAuthorization: Bearer PRIVATE","html_url":"https://github.com/acme/app/issues/42","state":"open","created_at":"2026-06-10T08:00:00Z","updated_at":"2026-06-12T14:00:00Z","comments":1}'
case "$2" in
  search/issues\?*) printf '{"total_count":3,"items":[%s]}' "$item" ;;
  repos/acme/app/issues/42) printf '%s' "$item";;
  repos/acme/app/issues/42/comments\?*) printf '%s' '[{"id":8,"user":{"login":"reader"},"body":"Please fix it","created_at":"2026-06-14T14:00:00Z"}]' ;;
  *) exit 1 ;;
esac
"#,
        );
        let client = Client::with_program(&Workspace::Project(root.clone()), exe).unwrap();
        for args in [
            json!({}),
            json!({"key":"0"}),
            json!({"url":"https://github.com/other/app/issues/42"}),
            json!({"url":"https://github.com/acme/app/pull/42"}),
            json!({"url":"https://github.com/acme/app/issues/42","key":"7"}),
        ] {
            let request: Read = serde_json::from_value(args).unwrap();
            assert!(request.fetch(&client, "project").is_err());
        }
        assert!(serde_json::from_value::<List>(json!({"environmentId":"cloud"})).is_err());
        assert!(serde_json::from_value::<Read>(json!({"key":"42","body":"send"})).is_err());
        for args in [
            json!({"projectId":"foreign"}),
            json!({"limit":51}),
            json!({"cursors":{"other":"1:2"}}),
        ] {
            let list: List = serde_json::from_value(args).unwrap();
            assert!(list.fetch(&client, "project").is_err());
        }
        assert!(!root.join("requests").exists());
        let list: List = serde_json::from_value(json!({"limit":1})).unwrap();
        let result = list.fetch(&client, "project").unwrap();
        assert_eq!(result["issues"][0]["key"], "42");
        assert!(result["issues"][0].get("body").is_none());
        let next: List =
            serde_json::from_value(json!({"limit":1,"cursors":result["nextCursors"]})).unwrap();
        next.fetch(&client, "project").unwrap();
        assert!(
            fs::read_to_string(root.join("requests"))
                .unwrap()
                .contains("page=2")
        );
        let request: Read =
            serde_json::from_value(json!({"url":result["issues"][0]["url"]})).unwrap();
        let detail = request.fetch(&client, "project").unwrap();
        assert_eq!(detail["title"], "Settings typo");
        assert!(detail["body"].as_str().unwrap().contains("Setings"));
        assert!(!detail.to_string().contains("PRIVATE"));
        assert_eq!(detail["comments"][0]["body"], "Please fix it");
        assert_eq!(detail["linkedPullRequests"][0]["title"], "Correct typo");
        assert_eq!(detail["linkedPullRequests"][0]["closesIssue"], true);
        assert_eq!(detail["capabilities"]["comment"], true);
        assert_eq!(detail["capabilities"]["internalComments"], false);
    }
}
