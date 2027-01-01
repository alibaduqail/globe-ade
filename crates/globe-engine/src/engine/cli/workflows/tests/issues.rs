//! Tracker triggers read a stand-in GitHub CLI kept beside the project, through
//! the real store. Each new item starts one run across looks, retries,
//! restarts and forgotten runs. Nothing from before the owner's opt-in starts.
use super::*;
use globe_core::git::{
    Stop, Workspace,
    issues::{Client, Connection, Service},
};
use globe_core::process::{Leftovers, Limit, capture};
use serde_json::json;
use std::process::Stdio;

const TRACKER: &str = r#"#!/bin/sh
set -eu
dir=${0%/*}
test "$1" = api
case "$2" in
  graphql)
    page=pulls
    for arg in "$@"; do
      case "$arg" in after=*) page="pulls-${arg#after=}" ;; esac
    done
    echo "graphql $page" >> "$dir/requests"; cat "$dir/$page.json" ;;
  search/issues\?*) echo "$2" >> "$dir/requests"; cat "$dir/issues.json" ;;
  *) exit 1 ;;
esac
"#;

fn git(root: &Path, args: &[&str]) {
    let mut cmd = std::process::Command::new("/usr/bin/git");
    cmd.args(args)
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let done = capture(
        &mut cmd,
        Duration::from_secs(10),
        Limit::Complete(8192),
        Leftovers::Stop,
        |_| false,
    );
    assert!(done.unwrap().status.success());
}

/// A project whose origin is github.com/acme/app, with nothing listed yet.
fn tracked() -> (Host, String) {
    let host = Host::new(TEXT);
    let root = host.engine.spaces()[0].root.clone();
    git(&root, &["init", "--template="]);
    git(
        &root,
        &["remote", "add", "origin", "git@github.com:acme/app.git"],
    );
    globe_testing::script(&host.dir.path().join("fixture-gh"), TRACKER);
    list_issues(&host, &[]);
    list_pulls(&host, &[]);
    let project = host.engine.spaces()[0].id();
    (host, project)
}

fn stamp(at: Timestamp) -> String {
    format!("{at:.3}")
}

fn yesterday() -> String {
    stamp(Timestamp::from_millisecond(Timestamp::now().as_millisecond() - 86_400_000).unwrap())
}

fn issue(repo: &str, number: u64, opened: &str, title: &str) -> Value {
    json!({
        "id": number + 100, "number": number, "title": title, "body": null,
        "html_url": format!("https://github.com/{repo}/issues/{number}"),
        "state": "open", "created_at": opened, "updated_at": opened, "comments": 2,
        "user": {"login": "ada"}, "labels": [{"name": "bug"}], "assignees": [{"login": "lin"}],
    })
}

fn list_issues(host: &Host, items: &[Value]) {
    list_issues_of(host, items, items.len());
}

/// A search that says `total` items match, as GitHub does when more pages follow.
fn list_issues_of(host: &Host, items: &[Value], total: usize) {
    let body = json!({"total_count": total, "incomplete_results": false, "items": items});
    fs::write(host.dir.path().join("issues.json"), body.to_string()).unwrap();
}

fn list_pulls(host: &Host, nodes: &[Value]) {
    list_pull_page(
        host,
        "pulls",
        nodes,
        json!({"hasNextPage": false, "endCursor": null}),
    );
}

/// One page of pull requests. `pulls` is the first, and `pulls-CURSOR` follows that cursor.
fn list_pull_page(host: &Host, page: &str, nodes: &[Value], info: Value) {
    let body = json!({"data": {
        "viewer": {"login": "ada"},
        "repository": {"nameWithOwner": "acme/app", "pullRequests": {
            "pageInfo": info,
            "nodes": nodes,
        }},
    }});
    fs::write(
        host.dir.path().join(format!("{page}.json")),
        body.to_string(),
    )
    .unwrap();
}

fn pull(number: u64, title: &str, created: Option<&str>, updated: &str) -> Value {
    let mut node = json!({
        "number": number, "title": title, "state": "OPEN", "isDraft": false,
        "updatedAt": updated, "author": {"login": "ada"},
        "headRefName": format!("branch-{number}"), "baseRefName": "main",
        "reviewDecision": "REVIEW_REQUIRED",
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]},
        "reviewRequests": {"nodes": [{"requestedReviewer": {"login": "ADA"}}]},
        "reviews": {"nodes": []},
    });
    if let Some(created) = created {
        node["createdAt"] = json!(created);
    }
    node
}

fn review(project: &str, options: &str) -> Action {
    define(&format!(
        r#"const {{ workflow, step, pullRequests, PullRequest }} = T3;
        workflow("review", {{
            version: 1,
            payload: PullRequest,
            triggers: [pullRequests.opened({{ project: "{project}"{options} }})],
        }}, Effect.fn(function* (pr) {{
            return yield* step("seen", {{ returns: Schema.String }},
                Effect.succeed(`${{pr.number}} ${{pr.headBranch}} ${{pr.state}}`));
        }}));"#
    ))
}

fn reads(host: &Host) -> usize {
    fs::read_to_string(host.dir.path().join("requests")).map_or(0, |text| text.lines().count())
}

/// A moment `minutes` after the test began, so each look is due again.
fn minute(start: Timestamp, minutes: i64) -> Timestamp {
    Timestamp::from_millisecond(start.as_millisecond() + minutes * 60_000).unwrap()
}

fn triage(project: &str) -> Action {
    define(&format!(
        r#"const {{ workflow, step, issues, Issue }} = T3;
        workflow("triage", {{
            version: 1,
            payload: Issue,
            triggers: [issues.opened({{ project: "{project}", labels: ["bug"] }})],
        }}, Effect.fn(function* (issue) {{
            return yield* step("seen", {{ returns: Schema.String }},
                Effect.succeed(`${{issue.displayKey}} ${{issue.title}} ${{issue.state.name}}`));
        }}));"#
    ))
}

fn turn_on(host: &Host, workflow: &str, project: &str, name: &str) -> Result<Hook, String> {
    let snapshot = request(
        &host.engine,
        Action::CreateHook {
            workflow: workflow.into(),
            version: None,
            project: project.into(),
            name: name.into(),
        },
    )?;
    Ok(snapshot
        .hooks
        .into_iter()
        .find(|hook| hook.name == name)
        .unwrap())
}

fn hook(host: &Host, id: &str) -> Hook {
    host.request(Action::List)
        .hooks
        .into_iter()
        .find(|hook| hook.id == id)
        .unwrap()
}

fn subjects(host: &Host) -> Vec<String> {
    let mut runs: Vec<_> = host
        .request(Action::List)
        .runs
        .into_iter()
        .filter_map(|run| run.subject)
        .collect();
    runs.sort();
    runs
}

#[test]
fn a_slow_tracker_does_not_hold_up_an_unrelated_turn() {
    let (host, project) = tracked();
    host.request(triage(&project));
    turn_on(&host, "triage", &project, "issues").unwrap();
    let dir = host.dir.path();
    let blocked = TRACKER.replace(
        "test \"$1\" = api",
        &format!(
            "touch \"$dir/reading\"\n{}\ntest \"$1\" = api",
            globe_testing::until("\"$dir/release\"")
        ),
    );
    globe_testing::script(&dir.join("fixture-gh"), &blocked);
    assert!(host.engine.poll_workflows());
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    while !dir.join("reading").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the tracker never started"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    host.request(define(PIPELINE));
    host.request(host.start());
    host.launch_with(ThreadState::Done, || assert!(host.engine.poll_workflows()));
    assert_eq!(reads(&host), 0);
    fs::write(dir.join("release"), "").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    while lock(host.engine.workflow_store().unwrap()).reading_tracker {
        assert!(
            std::time::Instant::now() < deadline,
            "the tracker did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(reads(&host), 1, "only one tracker read can run at a time");
}

#[test]
fn declared_tracker_triggers_check_their_payload_options_and_names() {
    let parse = |payload: &str, triggers: &str| {
        Definition::parse(&format!(
            r#"const {{ workflow, webhook, every, issues, pullRequests, Issue, PullRequest, Tick, WebhookRequest }} = T3;
            workflow("watched", {{version: 1, payload: {payload}, triggers: [{triggers}]}},
                () => Effect.succeed("done"));"#
        ))
    };
    let definition = parse(
        "Issue",
        r#"issues.opened({ project: "/p", labels: ["bug", "a", "bug"], query: "crash" }), T3.issues.opened({ project: "/p" })"#,
    )
    .unwrap();
    let restored = Definition::parse(&serde_json::to_string(&definition).unwrap()).unwrap();
    for definition in [&definition, &restored] {
        let names: Vec<_> = definition
            .openings()
            .iter()
            .map(|o| o.name.as_str())
            .collect();
        assert_eq!(names, ["issues", "issues-2"]);
        let first = definition.opening("issues").unwrap();
        assert_eq!(first.labels, ["a", "bug"]);
        assert_eq!(first.query.as_deref(), Some("crash"));
    }
    let pulls = parse(
        "PullRequest",
        r#"pullRequests.opened({ project: "/p", query: "fix" })"#,
    )
    .unwrap();
    assert!(pulls.opening("pull-requests").is_some());
    for (payload, triggers, error) in [
        ("Tick", r#"issues.opened({ project: "/p" })"#, "T3.Issue"),
        (
            "Issue",
            r#"pullRequests.opened({ project: "/p" })"#,
            "T3.PullRequest",
        ),
        (
            "Issue",
            r#"issues.opened({ project: "/p" }), webhook("push")"#,
            "alone",
        ),
        (
            "Issue",
            r#"issues.opened({ project: "/p" }), every("5 minutes")"#,
            "alone",
        ),
        (
            "Issue",
            r#"issues.opened({ project: "/p" }), pullRequests.opened({ project: "/p" })"#,
            "not both",
        ),
        (
            "Issue",
            r#"issues.opened({ project: "/p", labels: ["b", "a"] }), issues.opened({ project: "/p", labels: ["a", "b", "a"] })"#,
            "only once",
        ),
        (
            "PullRequest",
            r#"pullRequests.opened({ project: "/p", labels: ["bug"] })"#,
            "Unsupported",
        ),
        (
            "Issue",
            r#"issues.opened({ project: "/p", assignee: "me" })"#,
            "Unsupported",
        ),
        (
            "Issue",
            r#"issues.opened({ labels: ["bug"] })"#,
            "Name the project",
        ),
        (
            "Issue",
            r#"issues.opened({ project: " " })"#,
            "Name the project",
        ),
        (
            "Issue",
            r#"issues.closed({ project: "/p" })"#,
            "issues.opened",
        ),
        (
            "Issue",
            r#"issues.opened({ project: "/p", labels: ["a,b"] })"#,
            "commas",
        ),
        (
            "Issue",
            r#"issues.opened({ project: "/p", query: "" })"#,
            "query",
        ),
    ] {
        let refused = parse(payload, triggers).unwrap_err();
        assert!(refused.contains(error), "{triggers}: {refused}");
    }
    let many = (0..21)
        .map(|i| format!("'l{i}'"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        parse(
            "Issue",
            &format!("issues.opened({{ project: '/p', labels: [{many}] }})")
        )
        .is_err()
    );
}

#[test]
fn the_owner_turns_a_trigger_on_only_for_the_project_its_source_names() {
    let (host, project) = tracked();
    host.request(triage(&project));
    let refused = turn_on(&host, "triage", &project, "push").unwrap_err();
    assert!(refused.contains("issues"), "{refused}");
    host.request(define(
        r#"const { workflow, issues, Issue } = T3;
        workflow("elsewhere", { version: 1, payload: Issue,
            triggers: [issues.opened({ project: "/not/open/here" })] }, () => Effect.succeed("done"));"#,
    ));
    assert!(turn_on(&host, "elsewhere", &project, "issues").is_err());
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    assert_eq!(on.opened.as_deref(), Some("issues"));
    assert!(on.path.is_none());
    let exposed = host.request(Action::Hooks {
        id: Some(on.id.clone()),
    });
    assert!(exposed.hooks[0].path.is_none());
    let rotated = request(&host.engine, on.change(HookChange::Rotate)).unwrap_err();
    assert!(rotated.contains("webhook"), "{rotated}");
    assert_eq!(reads(&host), 0, "turning it on reads nothing");
}

#[test]
fn each_new_issue_starts_one_run_across_looks_restarts_and_forgotten_runs() {
    let (mut host, project) = tracked();
    host.request(triage(&project));
    let old = yesterday();
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let opened = stamp(Timestamp::now());
    let start = Timestamp::now();
    list_issues(
        &host,
        &[
            issue("acme/app", 3, &opened, "Crash on save"),
            issue("acme/app", 2, &opened, "Settings typo"),
            issue("acme/app", 1, &old, "Was already here"),
        ],
    );
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    let urls = [
        "https://github.com/acme/app/issues/2".to_owned(),
        "https://github.com/acme/app/issues/3".to_owned(),
    ];
    assert_eq!(subjects(&host), urls);
    let watched = hook(&host, &on.id);
    assert_eq!(watched.tracker.as_deref(), Some("github.com/acme/app"));
    assert_eq!(watched.error, None);
    assert_eq!(watched.revision, on.revision);
    let asked = fs::read_to_string(host.dir.path().join("requests")).unwrap();
    assert!(asked.contains("label%3A%22bug%22"), "{asked}");

    // Not due again within the minute. Then due, and nothing repeats.
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(reads(&host), 1);
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    assert_eq!(reads(&host), 2);
    assert_eq!(subjects(&host), urls);

    host.engine.advance_workflows(minute(start, 2)).unwrap();
    let listed = host.request(Action::List);
    assert!(
        listed.runs.iter().all(|r| r.status == Status::Completed),
        "{:?}",
        listed.runs
    );
    let results: Vec<_> = listed
        .runs
        .iter()
        .filter_map(|r| r.result.clone())
        .collect();
    assert!(
        results.contains(&json!("#2 Settings typo open")),
        "{results:?}"
    );
    let run = listed
        .runs
        .iter()
        .find(|r| r.subject.as_deref() == Some(urls[0].as_str()))
        .unwrap();
    let input = host
        .request(Action::Show {
            run_id: run.run_id.clone(),
        })
        .detail
        .unwrap()
        .input;
    assert_eq!(input["projectId"], project);
    assert_eq!(input["tracker"], "github");
    assert_eq!(input["author"]["login"], "ada");
    assert_eq!(input["labels"][0]["name"], "bug");
    assert_eq!(input["assignees"][0]["login"], "lin");

    host.restart();
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert_eq!(subjects(&host), urls);
    for run in host.request(Action::List).runs {
        host.request(run.change(Change::Forget));
    }
    host.engine.look_for_openings(minute(start, 4)).unwrap();
    assert!(
        subjects(&host).is_empty(),
        "receipts outlive forgotten runs"
    );

    let later = stamp(Timestamp::now());
    list_issues(
        &host,
        &[
            issue("acme/app", 4, &later, "Opened since"),
            issue("acme/app", 3, &opened, "Crash on save"),
        ],
    );
    host.engine.look_for_openings(minute(start, 5)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/issues/4"]);
}

#[test]
fn a_read_that_never_saved_starts_its_run_after_the_restart_once() {
    let (mut host, project) = tracked();
    host.request(triage(&project));
    turn_on(&host, "triage", &project, "issues").unwrap();
    let opened = stamp(Timestamp::now());
    let start = Timestamp::now();
    list_issues(&host, &[issue("acme/app", 7, &opened, "Lost")]);
    {
        // Read, then gone before the answer was saved.
        let job = host.engine.due_look(minute(start, 1)).unwrap().unwrap();
        assert!(host.engine.look(&job).is_ok());
    }
    host.restart();
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/issues/7"]);
}

#[test]
fn a_pause_revokes_the_trigger_even_while_its_tracker_answers() {
    let (host, project) = tracked();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    list_issues(
        &host,
        &[issue(
            "acme/app",
            5,
            &stamp(Timestamp::now()),
            "Seen mid-pause",
        )],
    );
    let job = host.engine.due_look(minute(start, 1)).unwrap().unwrap();
    let paused = host.request(on.change(HookChange::Pause)).hooks.remove(0);
    let look = host.engine.look(&job);
    host.engine
        .settle_look(job, look, minute(start, 1))
        .unwrap();
    assert!(subjects(&host).is_empty());
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    assert_eq!(reads(&host), 1, "a paused trigger reads nothing");

    std::thread::sleep(Duration::from_millis(5));
    let resumed = host
        .request(paused.change(HookChange::Resume))
        .hooks
        .remove(0);
    assert!(resumed.tracker.is_none());
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert!(
        subjects(&host).is_empty(),
        "what opened while paused starts nothing"
    );
    list_issues(
        &host,
        &[
            issue("acme/app", 6, &stamp(Timestamp::now()), "After resume"),
            issue("acme/app", 5, &stamp(start), "Seen mid-pause"),
        ],
    );
    host.engine.look_for_openings(minute(start, 4)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/issues/6"]);

    let job = host.engine.due_look(minute(start, 5)).unwrap().unwrap();
    host.request(hook(&host, &resumed.id).change(HookChange::Remove));
    let look = host.engine.look(&job);
    host.engine
        .settle_look(job, look, minute(start, 5))
        .unwrap();
    assert!(host.request(Action::List).hooks.is_empty());
}

#[test]
fn turning_workflows_back_on_starts_nothing_that_opened_while_they_were_off() {
    let (host, project) = tracked();
    host.request(triage(&project));
    turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    host.request(Action::Enable(false));
    list_issues(
        &host,
        &[issue("acme/app", 20, &stamp(Timestamp::now()), "While off")],
    );
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(reads(&host), 0);
    std::thread::sleep(Duration::from_millis(5));
    host.request(Action::Enable(true));
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    assert!(subjects(&host).is_empty());
    list_issues(
        &host,
        &[
            issue("acme/app", 21, &stamp(Timestamp::now()), "Back on"),
            issue("acme/app", 20, &stamp(start), "While off"),
        ],
    );
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/issues/21"]);
}

#[test]
fn a_project_whose_origin_moves_pauses_its_trigger_until_the_owner_resumes() {
    let (host, project) = tracked();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(
        hook(&host, &on.id).tracker.as_deref(),
        Some("github.com/acme/app")
    );
    let root = host.engine.spaces()[0].root.clone();
    git(
        &root,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:other/app.git",
        ],
    );
    list_issues(
        &host,
        &[issue("other/app", 8, &stamp(Timestamp::now()), "Elsewhere")],
    );
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    let moved = hook(&host, &on.id);
    assert!(moved.paused);
    assert!(moved.revision > on.revision);
    assert!(moved.error.as_deref().unwrap().contains("other/app"));
    assert!(subjects(&host).is_empty());

    std::thread::sleep(Duration::from_millis(5));
    host.request(moved.change(HookChange::Resume));
    list_issues(
        &host,
        &[
            issue("other/app", 9, &stamp(Timestamp::now()), "Approved"),
            issue("other/app", 8, &stamp(start), "Elsewhere"),
        ],
    );
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/other/app/issues/9"]);
    assert_eq!(
        hook(&host, &on.id).tracker.as_deref(),
        Some("github.com/other/app")
    );
}

#[test]
fn tracker_text_is_bounded_and_keeps_credentials_out_of_the_run() {
    let (host, project) = tracked();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    let opened = stamp(start);
    let mut loud = issue(
        "acme/app",
        11,
        &opened,
        "Rotate token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
    );
    loud["labels"] = json!(
        (0..30)
            .map(|i| json!({"name": format!("l{i}")}))
            .collect::<Vec<_>>()
    );
    // Reject invalid tracker records at the reader's 4096-byte bound.
    // A valid but long title must still fit the workflow's tighter bound.
    list_issues(&host, &[issue("acme/app", 12, &opened, &"x".repeat(5000))]);
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert!(host.request(Action::List).runs.is_empty());
    assert!(hook(&host, &on.id).error.is_some());
    let long = issue("acme/app", 12, &opened, &"x".repeat(4000));
    list_issues(&host, &[loud, long]);
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    let runs = host.request(Action::List).runs;
    assert_eq!(runs.len(), 2);
    for run in runs {
        let input = host
            .request(Action::Show { run_id: run.run_id })
            .detail
            .unwrap()
            .input;
        assert!(input["title"].as_str().unwrap().len() <= 1024);
        assert!(input["labels"].as_array().unwrap().len() <= 20);
        assert!(!input.to_string().contains("ghp_"));
    }
    let saved = fs::read_to_string(host.dir.path().join("data").join(store::FILE)).unwrap();
    assert!(!saved.contains("ghp_"));
}

#[test]
fn new_pull_requests_need_an_opening_time_and_match_the_query() {
    let (host, project) = tracked();
    host.request(review(&project, r#", query: "fix""#));
    let on = turn_on(&host, "review", &project, "pull-requests").unwrap();
    assert_eq!(on.opened.as_deref(), Some("pullRequests"));
    let now = stamp(Timestamp::now());
    let old = yesterday();
    let pull = |number: u64, title: &str, created: Option<&str>| pull(number, title, created, &now);
    list_pulls(
        &host,
        &[
            pull(14, "Fix login", Some(now.as_str())),
            pull(13, "Docs", Some(now.as_str())),
            pull(12, "No opening time", None),
            pull(10, "Fix from before", Some(old.as_str())),
        ],
    );
    let start = Timestamp::now();
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/pull/14"]);
    let watched = hook(&host, &on.id);
    assert_eq!(watched.tracker.as_deref(), Some("github.com/acme/app"));
    assert!(
        watched
            .error
            .as_deref()
            .unwrap()
            .contains("opening time it could not read")
    );
    host.engine.advance_workflows(minute(start, 1)).unwrap();
    let run = host.request(Action::List).runs.remove(0);
    assert_eq!(run.result, Some(json!("14 branch-14 open")));
    let input = host
        .request(Action::Show { run_id: run.run_id })
        .detail
        .unwrap()
        .input;
    assert_eq!(input["viewerReviewRequested"], true);
    assert_eq!(input["reviewDecision"], "review-required");
    assert_eq!(input["checksState"], "passing");
    assert_eq!(input["mergeability"], "unknown");
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    assert_eq!(host.request(Action::List).runs.len(), 1);
}

fn set_origin(host: &Host, url: &str) {
    let root = host.engine.spaces()[0].root.clone();
    git(&root, &["remote", "set-url", "origin", url]);
}

/// Resume the trigger as it is now, a moment after anything stamped before.
fn resume(host: &Host, id: &str) {
    std::thread::sleep(Duration::from_millis(5));
    host.request(hook(host, id).change(HookChange::Resume));
}

fn error(host: &Host, id: &str) -> String {
    hook(host, id).error.unwrap_or_default()
}

#[test]
fn a_remote_renamed_to_other_capitals_starts_nothing_twice() {
    let (mut host, project) = tracked();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    let opened = stamp(Timestamp::now());
    let crash = issue("acme/app", 3, &opened, "Crash on save");
    list_issues(&host, &[crash.clone(), crash]);
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/issues/3"]);

    set_origin(&host, "git@github.com:Acme/App.git");
    list_issues(&host, &[issue("Acme/App", 3, &opened, "Crash on save")]);
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    let watched = hook(&host, &on.id);
    assert!(!watched.paused);
    assert_eq!(watched.revision, on.revision);
    assert_eq!(watched.error, None);
    assert_eq!(subjects(&host), ["https://github.com/acme/app/issues/3"]);
    host.restart();
    for run in host.request(Action::List).runs {
        host.request(run.change(Change::Forget));
    }
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert!(subjects(&host).is_empty());
}

#[test]
fn a_resume_approves_only_the_tracker_its_pause_named() {
    let (host, project) = tracked();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    host.engine.look_for_openings(minute(start, 1)).unwrap();

    // A plain pause approves nothing new, even when the origin moved meanwhile.
    host.request(hook(&host, &on.id).change(HookChange::Pause));
    set_origin(&host, "git@github.com:other/app.git");
    resume(&host, &on.id);
    list_issues(
        &host,
        &[issue("other/app", 8, &stamp(Timestamp::now()), "Elsewhere")],
    );
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    let moved = hook(&host, &on.id);
    assert!(moved.paused);
    assert!(error(&host, &on.id).contains("now uses github.com/other/app"));

    // It moved again before the owner answered, so that Resume can't reach it.
    set_origin(&host, "git@github.com:third/app.git");
    resume(&host, &on.id);
    list_issues(
        &host,
        &[issue("third/app", 9, &stamp(Timestamp::now()), "Third")],
    );
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert!(hook(&host, &on.id).paused);
    let said = error(&host, &on.id);
    assert!(said.contains("read github.com/other/app"), "{said}");
    assert!(said.contains("now uses github.com/third/app"), "{said}");
    assert!(subjects(&host).is_empty());

    resume(&host, &on.id);
    list_issues(
        &host,
        &[
            issue("third/app", 10, &stamp(Timestamp::now()), "Approved"),
            issue("third/app", 9, &stamp(start), "Third"),
        ],
    );
    host.engine.look_for_openings(minute(start, 4)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/third/app/issues/10"]);
    let approved = hook(&host, &on.id);
    assert!(!approved.paused);
    assert_eq!(approved.tracker.as_deref(), Some("github.com/third/app"));
    assert_eq!(approved.error, None);
}

#[test]
fn what_a_trigger_passed_over_stays_on_it_until_the_owner_resumes_it() {
    let (host, project) = tracked();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    let opened = stamp(Timestamp::now());
    list_issues(
        &host,
        &[
            issue("acme/app", 30, &opened, "Readable"),
            issue("acme/app", 31, "soon", "No opening time"),
        ],
    );
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/issues/30"]);
    let passed = "Globe passed over items whose opening time it could not read.";
    assert_eq!(error(&host, &on.id), passed);

    // A failed read says why, and still says what was passed over.
    let partial = json!({"total_count": 0, "incomplete_results": true, "items": []});
    fs::write(host.dir.path().join("issues.json"), partial.to_string()).unwrap();
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    let said = error(&host, &on.id);
    assert!(
        said.starts_with("GitHub returned a partial search"),
        "{said}"
    );
    assert!(said.ends_with(passed), "{said}");

    list_issues(&host, &[issue("acme/app", 30, &opened, "Readable")]);
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert_eq!(error(&host, &on.id), passed);

    host.request(hook(&host, &on.id).change(HookChange::Pause));
    resume(&host, &on.id);
    list_issues(
        &host,
        &[
            issue("acme/app", 32, &stamp(Timestamp::now()), "After resume"),
            issue("acme/app", 30, &opened, "Readable"),
        ],
    );
    host.engine.look_for_openings(minute(start, 4)).unwrap();
    assert_eq!(hook(&host, &on.id).error, None);
    assert_eq!(subjects(&host).len(), 2);
}

#[test]
fn an_issue_look_says_when_it_could_not_reach_older_items() {
    let (host, project) = tracked();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    let opened = stamp(Timestamp::now());
    // GitHub says 150 match, and both pages a look reads are new.
    list_issues_of(
        &host,
        &[
            issue("acme/app", 41, &opened, "Burst"),
            issue("acme/app", 40, &opened, "Burst"),
        ],
        150,
    );
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(reads(&host), 2);
    assert_eq!(subjects(&host).len(), 2);
    let cut = error(&host, &on.id);
    assert!(cut.contains("one look reads"), "{cut}");

    // Oldest first would stop at the first old item and miss the rest.
    let newer = stamp(Timestamp::now());
    list_issues(
        &host,
        &[
            issue("acme/app", 1, &yesterday(), "Old"),
            issue("acme/app", 42, &newer, "New"),
        ],
    );
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    let said = error(&host, &on.id);
    assert!(
        said.starts_with("The tracker did not list issues newest first"),
        "{said}"
    );
    assert!(said.ends_with(&cut), "{said}");
    assert_eq!(subjects(&host).len(), 2);

    list_issues(
        &host,
        &[
            issue("acme/app", 42, &newer, "New"),
            issue("acme/app", 1, &yesterday(), "Old"),
        ],
    );
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert_eq!(subjects(&host).len(), 3);
    assert_eq!(error(&host, &on.id), cut);
}

#[test]
fn pull_request_pages_must_lead_somewhere_new() {
    let (host, project) = tracked();
    host.request(review(&project, ""));
    let on = turn_on(&host, "review", &project, "pull-requests").unwrap();
    let start = Timestamp::now();
    let now = stamp(Timestamp::now());
    let first = [pull(3, "Three", Some(now.as_str()), &now)];
    list_pull_page(
        &host,
        "pulls",
        &first,
        json!({"hasNextPage": true, "endCursor": null}),
    );
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert!(error(&host, &on.id).contains("no way to read them"));
    assert!(subjects(&host).is_empty());

    // A cursor that leads back to itself.
    list_pull_page(
        &host,
        "pulls",
        &first,
        json!({"hasNextPage": true, "endCursor": "c1"}),
    );
    list_pull_page(
        &host,
        "pulls-c1",
        &[pull(2, "Two", Some(now.as_str()), &now)],
        json!({"hasNextPage": true, "endCursor": "c1"}),
    );
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    assert!(error(&host, &on.id).contains("no way to read them"));
    assert!(subjects(&host).is_empty());

    // Three pages of recent updates, and still more.
    list_pull_page(
        &host,
        "pulls-c1",
        &[pull(2, "Two", Some(now.as_str()), &now)],
        json!({"hasNextPage": true, "endCursor": "c2"}),
    );
    list_pull_page(
        &host,
        "pulls-c2",
        &[pull(1, "One", Some(now.as_str()), &now)],
        json!({"hasNextPage": true, "endCursor": "c3"}),
    );
    host.engine.look_for_openings(minute(start, 3)).unwrap();
    assert_eq!(subjects(&host).len(), 3);
    let cut = error(&host, &on.id);
    assert!(cut.contains("one look reads"), "{cut}");
    assert!(!cut.contains("no way"), "{cut}");

    list_pulls(&host, &first);
    host.engine.look_for_openings(minute(start, 4)).unwrap();
    assert_eq!(subjects(&host).len(), 3);
    assert_eq!(error(&host, &on.id), cut);
}

#[test]
fn the_pull_request_query_reads_what_github_wrote() {
    let (host, project) = tracked();
    host.request(review(&project, r#", query: " AUTH ""#));
    turn_on(&host, "review", &project, "pull-requests").unwrap();
    let start = Timestamp::now();
    let now = stamp(Timestamp::now());
    list_pulls(
        &host,
        &[
            pull(20, "Fix auth token refresh", Some(now.as_str()), &now),
            pull(21, "Docs", Some(now.as_str()), &now),
        ],
    );
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(subjects(&host), ["https://github.com/acme/app/pull/20"]);
    let run = host.request(Action::List).runs.remove(0);
    let input = host
        .request(Action::Show { run_id: run.run_id })
        .detail
        .unwrap()
        .input;
    // The saved payload still hides the line that looked like a credential.
    let title = input["title"].as_str().unwrap();
    assert!(!title.contains("token"), "{title}");
}

/// A stand-in for curl that answers as Jira Cloud. It keeps the address and
/// body of each request, and never the login.
const JIRA: &str = r#"#!/bin/sh
set -eu
dir=${0%/*}
config=$(cat)
url=$(printf '%s\n' "$config" | sed -n 's/^url = "\(.*\)"$/\1/p')
printf 'curl %s\n' "$url" >> "$dir/requests"
printf '%s\n' "$config" | sed -n 's/^data-binary = /sent /p' >> "$dir/requests"
case "$url" in
  https://acme.atlassian.net/rest/api/3/project/ENG) printf '%s' '{"id":"1","key":"ENG"}' ;;
  https://acme.atlassian.net/rest/api/3/myself) printf '%s' '{"accountId":"a1","displayName":"Ada"}' ;;
  https://acme.atlassian.net/rest/api/3/search/jql) cat "$dir/jira.json" ;;
  *) exit 7 ;;
esac
printf '\n200'
"#;

const JIRA_TOKEN: &str = "example-token-123";

fn jira_issues(host: &Host, opened: &str) {
    let opened = opened.replace('Z', "+0000");
    let body = json!({"issues": [{
        "id": "10012", "key": "ENG-12",
        "fields": {
            "summary": "Search fails",
            "status": {"name": "In Review", "statusCategory": {"key": "indeterminate"}},
            "project": {"key": "ENG"},
            "reporter": {"displayName": "Erin", "accountId": "e1"},
            "assignee": null, "labels": ["bug"],
            "created": opened, "updated": opened,
        },
    }]});
    fs::write(host.dir.path().join("jira.json"), body.to_string()).unwrap();
}

#[test]
fn a_connected_tracker_is_read_and_approved_by_its_site_and_scope() {
    let (host, project) = tracked();
    let curl = host.dir.path().join("fixture-curl");
    globe_testing::script(&curl, JIRA);
    let workspace = Workspace::Project(host.engine.spaces()[0].root.clone());
    let connection =
        Connection::new(Service::Jira, "acme", "ENG", "ada@example.com", JIRA_TOKEN).unwrap();
    let connected = Client::connect(
        &workspace,
        &host.dir.path().join("data"),
        connection,
        curl,
        &Stop::default(),
    )
    .unwrap();
    host.request(triage(&project));
    let on = turn_on(&host, "triage", &project, "issues").unwrap();
    let start = Timestamp::now();
    jira_issues(&host, &stamp(Timestamp::now()));
    host.engine.look_for_openings(minute(start, 1)).unwrap();
    assert_eq!(
        subjects(&host),
        ["https://acme.atlassian.net/browse/ENG-12"]
    );
    let watched = hook(&host, &on.id);
    assert_eq!(
        watched.tracker.as_deref(),
        Some("jira:acme.atlassian.net/ENG")
    );
    assert_eq!(watched.error, None);
    let asked = fs::read_to_string(host.dir.path().join("requests")).unwrap();
    assert!(asked.contains("ORDER BY created DESC"), "{asked}");
    assert!(asked.contains("labels = "), "{asked}");
    assert!(
        !asked.contains("graphql") && !asked.contains("search/issues"),
        "{asked}"
    );

    host.engine.advance_workflows(minute(start, 1)).unwrap();
    let run = host.request(Action::List).runs.remove(0);
    assert_eq!(run.result, Some(json!("ENG-12 Search fails In Review")));
    let input = host
        .request(Action::Show { run_id: run.run_id })
        .detail
        .unwrap()
        .input;
    assert_eq!(input["tracker"], "jira");
    assert_eq!(input["host"], "acme.atlassian.net");
    assert_eq!(input["scope"], "ENG");
    assert_eq!(input["key"], "12");
    assert_eq!(input["author"]["login"], "Erin");
    let saved = fs::read_to_string(host.dir.path().join("data").join(store::FILE)).unwrap();
    assert!(!saved.contains(JIRA_TOKEN) && !saved.contains("ada@example.com"));

    // Without the connection the project reads its remote's host, which the owner never approved.
    connected.disconnect().unwrap();
    list_issues(
        &host,
        &[issue("acme/app", 5, &stamp(Timestamp::now()), "On GitHub")],
    );
    host.engine.look_for_openings(minute(start, 2)).unwrap();
    let moved = hook(&host, &on.id);
    assert!(moved.paused);
    let said = moved.error.unwrap_or_default();
    assert!(said.contains("read jira:acme.atlassian.net/ENG"), "{said}");
    assert!(said.contains("now uses github.com/acme/app"), "{said}");
    assert_eq!(subjects(&host).len(), 1);
}
