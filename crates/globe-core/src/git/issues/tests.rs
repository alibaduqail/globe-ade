use super::*;
use crate::git::command::text;
use serde_json::{Value, json};
use std::{ffi::OsStr, fs};
use tempfile::TempDir;

pub(super) fn fixture(remote: &str) -> (TempDir, Workspace) {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().canonicalize().unwrap();
    text(
        &project,
        &["init", "--template=", "-b", "main"].map(OsStr::new),
    )
    .unwrap();
    text(
        &project,
        &["remote", "add", "origin", remote].map(OsStr::new),
    )
    .unwrap();
    (root, Workspace::Project(project))
}

#[test]
fn checkout_selects_the_tracker_and_rejects_ambiguous_or_untrusted_origins() {
    for (remote, expected) in [
        (
            "git@github.com:acme/app.git",
            Some("https://github.com/acme/app/issues/17"),
        ),
        (
            "https://gitlab.com/org/team/app.git",
            Some("https://gitlab.com/org/team/app/-/issues/17"),
        ),
        (
            "ssh://git@codeberg.org/team/app.git",
            Some("https://codeberg.org/team/app/issues/17"),
        ),
        (
            "https://GitHub.com:443/team/app.git",
            Some("https://github.com/team/app/issues/17"),
        ),
        (
            "ssh://git@gitea.com:22/team/app",
            Some("https://gitea.com/team/app/issues/17"),
        ),
        ("https://github.com:8443/team/app", None),
        ("https://github.com.evil.invalid/team/app", None),
        ("https://user:fake@github.com/team/app", None),
        ("https://github.com/team/../app", None),
        ("https://github.com/team/app?x=1", None),
    ] {
        let (dir, workspace) = fixture(remote);
        let target = Target::resolve(&workspace);
        assert_eq!(target.ok().map(|t| t.url(17)).as_deref(), expected);
        text(
            dir.path(),
            &[
                "config",
                "--add",
                "remote.origin.url",
                "https://github.com/other/project",
            ]
            .map(OsStr::new),
        )
        .unwrap();
        assert!(Target::resolve(&workspace).is_err());
    }
}

fn tracker(remote: &str) -> (TempDir, Client) {
    let (dir, workspace) = fixture(remote);
    let program = dir.path().join("tracker");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
dir="${0%/*}"
test "$PWD" = /
test "$1" = api
case "$2" in
  --host)
    test "$3" = "https://codeberg.org"
    method="$5"; shift 5
    if test "$1" = "--input"; then shift 2; fi
    path="${1#https://codeberg.org/api/v1/}"
    ;;
  *)
    path="$2"
    test "$3" = --hostname
    test "$4" = github.com || test "$4" = gitlab.com
    method="$6"
    ;;
esac
printf '%s\n' "$method $path" >> "$dir/requests"
case "$method $path" in
  "POST graphql") cat > "$dir/query"; cat "$dir/related" ;;
  "GET "*/closed_by\?*) cat "$dir/closing" ;;
  "GET "*/related_merge_requests\?*|"GET "*/timeline\?*) cat "$dir/related" ;;
  "GET user") cat "$dir/viewer" ;;
  "GET repos/acme/app/labels?"*) cat "$dir/repo-labels" ;;
  "GET orgs/acme/labels?"*) cat "$dir/org-labels" ;;
  "GET repos/acme/app"|"GET projects/org%2Fteam%2Fapp") cat "$dir/repo" ;;
  "GET users?"*) cat "$dir/users" ;;
  "GET search/issues?"*|"GET "*/issues\?*) cat "$dir/list" ;;
  "GET "*/comments\?*page=2) cat "$dir/comments-2" ;;
  "GET "*/notes\?*|"GET "*/comments\?*) cat "$dir/comments" ;;
  "GET "*/issues/17) cat "$dir/detail" ;;
  "POST "*|"PATCH "*|"PUT "*)
    cat > "$dir/body"
    cat "$dir/result"
    ;;
  *) exit 5 ;;
esac
"#,
    );
    let client = Client::with_program(&workspace, program).unwrap();
    (dir, client)
}

fn reply(dir: &TempDir, name: &str, value: &Value) {
    fs::write(dir.path().join(name), serde_json::to_vec(value).unwrap()).unwrap();
}

fn github_issue() -> Value {
    json!({"id":181,"number":17,"title":"Broken search", "body":"  Sample",
        "html_url":"https://github.com/acme/app/issues/17",
        "state":"open", "user":{"login":"erin"}, "labels":[{"name":"help wanted"}],
        "assignees":[{"login":"ada"}], "comments":1,
        "created_at":"2026-09-14T14:00:00Z","updated_at":"2026-09-15T14:00:00Z"})
}

#[test]
fn search_is_scoped_paged_and_never_returns_pulls_or_foreign_issues() {
    let (dir, client) = tracker("git@github.com:acme/app.git");
    let filter = Filter {
        query: "broken repo:other/team".into(),
        labels: vec!["help wanted".into()],
        assignee: "ada".into(),
        ..Default::default()
    };
    reply(
        &dir,
        "list",
        &json!({"total_count":3,"items":[github_issue()]}),
    );
    let page = client.list(&filter, 2, 1, &Stop::default()).unwrap();
    assert_eq!(page.issues[0].title, "Broken search");
    assert_eq!(page.issues[0].assignees, ["ada"]);
    assert!(page.more);
    let request = fs::read_to_string(dir.path().join("requests")).unwrap();
    let query = request.trim().split_once('?').unwrap().1;
    let params =
        url::form_urlencoded::parse(query.as_bytes()).collect::<std::collections::HashMap<_, _>>();
    assert_eq!(
        params["q"],
        r#"is:issue repo:acme/app is:open label:"help wanted" assignee:"ada" "broken" "repo:other/team""#
    );
    assert_eq!(params["per_page"], "1");
    assert_eq!(params["page"], "2");
    for mut invalid in [github_issue(), github_issue()].into_iter().enumerate() {
        if invalid.0 == 0 {
            invalid.1["pull_request"] = json!({});
        } else {
            invalid.1["html_url"] = json!("https://github.com/other/team/issues/17");
        }
        reply(&dir, "list", &json!({"total_count":1,"items":[invalid.1]}));
        assert!(client.list(&filter, 1, 1, &Stop::default()).is_err());
    }
}

fn gitlab_issue() -> Value {
    json!({"id":710,"iid":17,"title":"Broken search", "description":"  Keep formatting",
        "web_url":"https://gitlab.com/org/team/app/-/issues/17",
        "state":"opened", "author":{"username":"erin"}, "labels":["help wanted"],
        "assignees":[{"username":"ada","id":4}], "user_notes_count":1,
        "created_at":"2026-09-14T14:00:00Z","updated_at":"2026-09-15T14:00:00Z"})
}

#[test]
fn gitlab_reads_nested_project_ids_and_only_human_notes() {
    let (dir, client) = tracker("https://gitlab.com/org/team/app.git");
    let filter = Filter {
        query: "fix & state=closed".into(),
        involvement: Involvement::Assigned,
        assignee: "ada".into(),
        ..Default::default()
    };
    reply(&dir, "viewer", &json!({"id":4,"username":"ada"}));
    reply(&dir, "list", &json!([gitlab_issue()]));
    let page = client.list(&filter, 1, 20, &Stop::default()).unwrap();
    assert_eq!(page.issues[0].number, 17);
    let request = fs::read_to_string(dir.path().join("requests")).unwrap();
    assert!(request.contains("GET projects/org%2Fteam%2Fapp/issues?state=opened"));
    assert!(request.contains("search=fix+%26+state%3Dclosed"));
    assert_eq!(request.matches("GET user\n").count(), 1);
    let mr = json!({"iid":3,"title":"Search index","state":"opened","web_url":"https://gitlab.com/org/team/app/-/merge_requests/3"});
    reply(&dir, "related", &json!([mr]));
    reply(&dir, "closing", &json!([mr]));
    reply(&dir, "detail", &gitlab_issue());
    reply(
        &dir,
        "comments",
        &json!([
            {"id":2,"system":true,"body":"reopened"},
            {"id":1,"author":{"username":"ada"},"body":"Looks good","created_at":"2026-09-15T14:00:00Z"}
        ]),
    );
    let detail = client.read(17, 1, &Stop::default()).unwrap();
    assert_eq!(detail.issue.body, "  Keep formatting");
    assert_eq!(detail.comments.len(), 1);
    assert_eq!(detail.comments[0].author.as_deref(), Some("ada"));
    assert_eq!(detail.comments[0].body, "Looks good");
    assert!(!detail.more);
    let related = detail.related.unwrap();
    assert_eq!(related.pulls.len(), 1);
    assert!(related.pulls[0].closes);
    let mut moved = gitlab_issue();
    moved["iid"] = json!(18);
    moved["web_url"] = json!("https://gitlab.com/org/team/app/-/issues/18");
    reply(&dir, "detail", &moved);
    assert!(client.read(17, 1, &Stop::default()).is_err());
}

fn signed_in(dir: &TempDir) {
    reply(dir, "viewer", &json!({"id":2,"login":"ada"}));
    reply(dir, "repo", &json!({"id":42,"full_name":"acme/app"}));
    reply(dir, "detail", &github_issue());
    reply(dir, "comments", &json!([]));
}

#[test]
fn github_comments_page_back_from_the_newest_without_gaps_or_repeated_rows() {
    let (dir, client) = tracker("git@github.com:acme/app.git");
    let mut issue = github_issue();
    issue["comments"] = json!(21);
    reply(&dir, "detail", &issue);
    let rows: Vec<_> = (1..=21)
        .map(|id| json!({"id":id,"body":"note","created_at":"2026-01-01T00:00:00Z"}))
        .collect();
    reply(&dir, "comments", &json!(&rows[..20]));
    reply(&dir, "comments-2", &json!(&rows[20..]));
    let stop = Stop::default();
    let latest = client.read(17, 1, &stop).unwrap();
    assert!(latest.more);
    assert_eq!(
        latest
            .comments
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        (2..=21).map(|id| id.to_string()).collect::<Vec<_>>()
    );
    let oldest = client.read(17, 2, &stop).unwrap();
    assert!(!oldest.more);
    assert_eq!(oldest.comments.len(), 1);
    assert_eq!(oldest.comments[0].id, "1");
    assert!(client.read(17, 3, &stop).unwrap().comments.is_empty());
}

#[test]
fn approval_is_for_one_tracker_account_repository_issue_and_payload() {
    let (dir, client) = tracker("https://github.com/acme/app.git");
    signed_in(&dir);
    let stop = Stop::default();
    let original = client.read(17, 1, &stop).unwrap().issue;
    let body = "  @ada\n--input=@secret";
    let review = || {
        client
            .review(Some(&original), Change::Comment(body.into()), &stop)
            .unwrap()
    };
    for (file, changed) in [
        ("viewer", json!({"id":3,"login":"ada"})),
        ("repo", json!({"id":100,"full_name":"acme/app"})),
        ("detail", {
            let mut v = github_issue();
            v["body"] = json!("new description");
            v
        }),
    ] {
        let approved = review();
        reply(&dir, file, &changed);
        assert!(approved.publish().is_err());
        assert!(!dir.path().join("body").exists());
        signed_in(&dir);
    }
    let expired = review().publish_if(|| Err("The requesting turn ended.".into()));
    assert_eq!(expired.unwrap_err(), "The requesting turn ended.");
    assert!(!dir.path().join("body").exists());
    let approved = review();
    assert_eq!(approved.viewer(), "ada");
    assert!(!dir.path().join("body").exists());
    reply(&dir, "result", &json!({"id":14,"body":body}));
    assert_eq!(approved.publish().unwrap(), 17);
    let requests = fs::read_to_string(dir.path().join("requests")).unwrap();
    assert_eq!(
        requests
            .lines()
            .filter(|r| r.starts_with("POST repos/"))
            .collect::<Vec<_>>(),
        ["POST repos/acme/app/issues/17/comments"]
    );
    assert!(!requests.contains("secret"));
    let sent: Value = serde_json::from_slice(&fs::read(dir.path().join("body")).unwrap()).unwrap();
    assert_eq!(sent, json!({"body":body}));
}

#[test]
fn changed_origins_and_comment_responses_for_another_issue_do_not_confirm_a_write() {
    let (dir, client) = tracker("https://github.com/acme/app.git");
    signed_in(&dir);
    let stop = Stop::default();
    let other = json!({"id":8,"issue_url":"https://api.github.com/repos/acme/app/issues/19",
        "body":"Done","created_at":"2026-01-01T00:00:00Z"});
    reply(&dir, "comments", &json!([other]));
    let detail = client.read(17, 1, &stop).unwrap();
    assert!(detail.comments_unavailable && detail.comments.is_empty());
    let review = || {
        client
            .review(Some(&detail.issue), Change::Comment("Done".into()), &stop)
            .unwrap()
    };
    let approved = review();
    let change = |origin: &str| {
        text(
            dir.path(),
            &["remote", "set-url", "origin", origin].map(OsStr::new),
        )
        .unwrap()
    };
    change("https://github.com/acme/other.git");
    assert!(approved.publish().is_err());
    assert!(!dir.path().join("body").exists());
    change("https://github.com/acme/app.git");
    reply(&dir, "result", &other);
    assert!(review().publish().is_err());
    assert_eq!(sent(&dir), json!({"body":"Done"}));
}

#[test]
fn linked_pulls_are_scoped_to_the_verified_issue_and_never_follow_external_urls() {
    let (dir, client) = tracker("git@github.com:acme/app.git");
    signed_in(&dir);
    let link = json!({"__typename":"PullRequest","number":11,"url":"https://github.com/acme/app/pull/11","title":"Fix search","state":"MERGED"});
    let mut response = json!({"data":{"repository":{"nameWithOwner":"acme/app","issue":{"number":17,
        "closing":{"nodes":[link],"pageInfo":{"hasNextPage":false}},
        "cited":{"nodes":[{"source":link},{"source":{"__typename":"PullRequest","number":12,"url":"https://elsewhere.invalid/acme/app/pull/12","title":"Ignored","state":"OPEN"}}],"pageInfo":{"hasPreviousPage":true}}
    }}}});
    reply(&dir, "related", &response);
    let stop = Stop::default();
    let detail = client.read(17, 1, &stop).unwrap();
    let links = detail.related.unwrap();
    assert_eq!(links.pulls.len(), 1);
    assert_eq!(links.pulls[0].title, "Fix search");
    assert_eq!(links.pulls[0].state, "merged");
    assert!(links.pulls[0].closes);
    assert!(links.truncated);
    let query: Value =
        serde_json::from_slice(&fs::read(dir.path().join("query")).unwrap()).unwrap();
    assert_eq!(
        query["variables"],
        json!({"owner":"acme","name":"app","number":17})
    );
    assert!(query["query"].as_str().unwrap().starts_with("query "));
    assert!(
        !fs::read_to_string(dir.path().join("requests"))
            .unwrap()
            .contains("elsewhere")
    );
    response["data"]["repository"]["issue"]["number"] = json!(18);
    reply(&dir, "related", &response);
    let detail = client.read(17, 1, &stop).unwrap();
    assert!(detail.related.is_none());
    assert_eq!(detail.issue.title, "Broken search");
}

fn sent(dir: &TempDir) -> Value {
    serde_json::from_slice(&fs::read(dir.path().join("body")).unwrap()).unwrap()
}

#[test]
fn editing_sends_only_changed_fields_and_checks_the_tracker_applied_them() {
    let (dir, client) = tracker("https://github.com/acme/app.git");
    signed_in(&dir);
    let stop = Stop::default();
    let old = client.read(17, 1, &stop).unwrap().issue;
    let create = Change::Create(Fields::from(&old));
    reply(&dir, "result", &github_issue());
    assert_eq!(
        client
            .review(None, create, &stop)
            .unwrap()
            .publish()
            .unwrap(),
        17
    );
    assert_eq!(
        sent(&dir),
        json!({"title":"Broken search","body":"  Sample","labels":["help wanted"],"assignees":["ada"]})
    );
    assert!(
        client
            .review(Some(&old), Change::Edit(Fields::from(&old)), &stop)
            .is_err()
    );
    let mut draft = Fields::from(&old);
    draft.labels.clear();
    draft.body.clear();
    let edit = || {
        client
            .review(Some(&old), Change::Edit(draft.clone()), &stop)
            .unwrap()
    };
    assert!(edit().publish().is_err());
    let mut updated = github_issue();
    updated["labels"] = json!([]);
    updated["body"] = Value::Null;
    reply(&dir, "result", &updated);
    assert_eq!(edit().publish().unwrap(), 17);
    assert_eq!(sent(&dir), json!({"labels":[],"body":""}));
}

#[test]
fn gitlab_transitions_use_iid_not_the_global_id_and_resolve_assignees() {
    let (dir, client) = tracker("git@gitlab.com:org/team/app.git");
    reply(&dir, "viewer", &json!({"id":2,"username":"ada"}));
    reply(
        &dir,
        "repo",
        &json!({"id":12,"path_with_namespace":"org/team/app"}),
    );
    reply(&dir, "users", &json!([{"id":4,"username":"ada"}]));
    let mut current = gitlab_issue();
    reply(&dir, "detail", &current);
    reply(&dir, "comments", &json!([]));
    reply(&dir, "result", &current);
    let stop = Stop::default();
    let draft = Fields::from(&client.read(17, 1, &stop).unwrap().issue);
    assert_eq!(
        client
            .review(None, Change::Create(draft), &stop)
            .unwrap()
            .publish()
            .unwrap(),
        17
    );
    assert_eq!(
        sent(&dir),
        json!({"title":"Broken search","description":"  Keep formatting","labels":"help wanted","assignee_ids":[4]})
    );
    for (state, event, result) in [
        (State::Closed, "close", "closed"),
        (State::Open, "reopen", "opened"),
    ] {
        let original = client.read(17, 1, &stop).unwrap().issue;
        let review = client
            .review(Some(&original), Change::SetState(state), &stop)
            .unwrap();
        current["state"] = json!(result);
        reply(&dir, "result", &current);
        assert_eq!(review.publish().unwrap(), 17);
        assert_eq!(sent(&dir), json!({"state_event":event}));
        reply(&dir, "detail", &current);
    }
    let requests = fs::read_to_string(dir.path().join("requests")).unwrap();
    assert_eq!(
        requests
            .lines()
            .filter(|s| *s == "PUT projects/org%2Fteam%2Fapp/issues/17")
            .count(),
        2
    );
}

#[test]
fn codeberg_uses_the_configured_gitea_host_for_the_entire_review() {
    let (dir, client) = tracker("git@codeberg.org:acme/app.git");
    signed_in(&dir);
    let mut issue = github_issue();
    issue["html_url"] = json!("https://codeberg.org/acme/app/issues/17");
    issue["comments"] = json!(0);
    reply(&dir, "list", &json!([issue]));
    reply(&dir, "detail", &issue);
    let stop = Stop::default();
    reply(
        &dir,
        "related",
        &json!([{"type":"pull_ref","ref_issue":{
            "number":25,"html_url":"https://codeberg.org/acme/app/pulls/25","title":"Search fix",
            "state":"closed","pull_request":{"merged":true}
        }}]),
    );
    let linked = client.read(17, 1, &stop).unwrap().related.unwrap();
    assert_eq!(linked.pulls[0].state, "merged");
    let item = client
        .list(&Filter::default(), 1, 20, &stop)
        .unwrap()
        .issues
        .remove(0);
    let review = client
        .review(Some(&item), Change::SetState(State::Closed), &stop)
        .unwrap();
    issue["state"] = json!("closed");
    reply(&dir, "result", &issue);
    assert_eq!(review.publish().unwrap(), 17);
    assert_eq!(sent(&dir), json!({"state":"closed"}));
    let requests = fs::read_to_string(dir.path().join("requests")).unwrap();
    assert!(requests.contains("PATCH repos/acme/app/issues/17"));
}

#[test]
fn forgejo_resolves_reviewed_label_names_and_refuses_replaced_label_ids() {
    let (dir, client) = tracker("git@codeberg.org:acme/app.git");
    signed_in(&dir);
    let mut issue = github_issue();
    issue["html_url"] = json!("https://codeberg.org/acme/app/issues/17");
    issue["comments"] = json!(0);
    reply(&dir, "detail", &issue);
    let stop = Stop::default();
    let item = client.read(17, 1, &stop).unwrap().issue;
    let mut fields = Fields::from(&item);
    fields.labels = vec!["bug".into(), "mac".into()];
    reply(&dir, "repo-labels", &json!([{"name":"bug","id":11}]));
    reply(
        &dir,
        "org-labels",
        &json!([{"name":"bug","id":8},{"name":"mac","id":12}]),
    );
    let review = || {
        client
            .review(Some(&item), Change::Edit(fields.clone()), &stop)
            .unwrap()
    };
    let approved = review();
    reply(&dir, "repo-labels", &json!([{"name":"bug","id":20}]));
    assert!(approved.publish().is_err());
    assert!(!dir.path().join("body").exists());
    reply(
        &dir,
        "result",
        &json!([{"name":"mac","id":12},{"name":"bug","id":20}]),
    );
    assert_eq!(review().publish().unwrap(), 17);
    assert_eq!(sent(&dir), json!({"labels":[20,12]}));
    assert!(
        fs::read_to_string(dir.path().join("requests"))
            .unwrap()
            .contains("PUT repos/acme/app/issues/17/labels")
    );
    fields.title = "Also changed".into();
    assert!(
        client
            .review(Some(&item), Change::Edit(fields.clone()), &stop)
            .is_err()
    );
    fields.labels = vec!["bug".into(), "bug".into()];
    assert!(client.review(None, Change::Create(fields), &stop).is_err());
}

#[test]
fn cancelled_oversized_or_failed_reads_never_return_cli_diagnostics() {
    let (dir, client) = tracker("https://github.com/acme/app.git");
    let stop = Stop::default();
    stop.now();
    assert!(client.list(&Filter::default(), 1, 10, &stop).is_err());
    assert!(!dir.path().join("requests").exists());
    fs::write(dir.path().join("list"), vec![b'x'; MAX_RESPONSE + 1]).unwrap();
    let error = client
        .list(&Filter::default(), 1, 10, &Stop::default())
        .err()
        .unwrap();
    assert!(error.len() < 256);
    globe_testing::script(
        &client.program,
        "#!/bin/sh\necho PRIVATE_DIAGNOSTIC >&2\nexit 1\n",
    );
    let error = client.read(17, 1, &Stop::default()).err().unwrap();
    assert!(!error.contains("PRIVATE_DIAGNOSTIC"));
    assert!(!error.contains(dir.path().to_str().unwrap()));
}
