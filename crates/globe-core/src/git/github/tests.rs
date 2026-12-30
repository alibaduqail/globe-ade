use super::{Checks, Gh, PullRequest, Stage, repository};
use crate::git::{Stop, Target, command::text, create};
use serde_json::{Value, json};
use std::{ffi::OsStr, fs, path::Path};
use tempfile::{TempDir, tempdir};

fn git(root: &Path, args: &[&str]) {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    text(root, &args).expect("scratch git");
}

fn fixture() -> (TempDir, Target, Gh) {
    let dir = tempdir().expect("scratch directory");
    let project = dir.path().join("project");
    let root = dir.path().join("thread");
    fs::create_dir(&project).expect("project");
    git(&project, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Globe"),
        ("user.email", "tests@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(&project, &["config", key, value]);
    }
    git(&project, &["commit", "--allow-empty", "-m", "start"]);
    git(
        &project,
        &["remote", "add", "origin", "git@github.com:team/app.git"],
    );
    let tree =
        create(&project, &root, "globe/task", None, &Stop::default()).expect("linked worktree");
    let program = dir.path().join("gh");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
dir=${0%/*}
test "$PWD" = /
test "$1" = api
test "$3" = --hostname
test "$4" = github.com
case "$2" in
  graphql)
    case "$6" in
      *fragment*) printf '%s\n' "$@" > "$dir/asked" ;;
      *viewer*)
        test "$8" = owner=team
        test "${10}" = name=app
        test "${12}" = branch=globe/task
        test "${14}" = qualified=refs/heads/globe/task
        ;;
      *) exit 1 ;;
    esac
    cat "$dir/response"
    ;;
  *)
    printf '%s\0' "$@" >> "$dir/writes"
    echo '{"number":42}'
    ;;
esac
"#,
    );
    (
        dir,
        Target {
            project,
            root,
            tree,
        },
        Gh(program),
    )
}

fn respond(dir: &TempDir, sha: &str, pulls: Value) {
    respond_as(dir, sha, pulls, "reviewer");
}

fn respond_as(dir: &TempDir, sha: &str, pulls: Value, viewer: &str) {
    let value = json!({"data":{"viewer":{"login":viewer},"repository":{
        "nameWithOwner":"Team/App",
        "ref":{"target":{"oid":sha}},
        "pullRequests":{"pageInfo":{"hasNextPage":false},"nodes":pulls}
    }}});
    fs::write(dir.path().join("response"), value.to_string()).expect("response");
}

fn pull() -> Value {
    json!({
        "number":19,"title":"Draft", "baseRefName":"main",
        "headRefName":"globe/task","headRepository":{"nameWithOwner":"team/app"},"headRefOid":"abc",
        "comments":{"nodes":[{"author":{"login":"sam"},"body":"Issue comment","createdAt":"2026-01-01T00:00:00Z"}]},
        "reviews":{"nodes":[{"author":{"login":"max"},"body":"Review","createdAt":"2026-01-01T01:00:00Z"},{"body":""}]},
        "reviewThreads":{"nodes":[{"path":"src/file.rs","line":null,"originalLine":4,
            "comments":{"nodes":[{"author":null,"body":"Inline","createdAt":"2026-01-01T02:00:00Z"}]}}]},
        "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE","contexts":{
            "pageInfo":{"hasNextPage":false},
            "nodes":[
                {"name":"Tests","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://ci.example.com/tests"},
                {"name":"Build","status":"IN_PROGRESS","conclusion":null},
                {"context":"Preview","state":"PENDING","targetUrl":"file:///etc/passwd"}
            ]
        }}}}]}
    })
}

#[test]
fn only_literal_github_origins_are_accepted() {
    for url in [
        "git@github.com:team/app.git",
        "https://github.com/team/app/",
        "ssh://git@github.com/team/app.git",
    ] {
        assert_eq!(repository(url).expect("valid origin"), "team/app");
    }
    for url in [
        "./app",
        "https://github.com.evil.org/team/app",
        "https://user@github.com/team/app",
        "git@github.com:team/../app",
        "https://github.com/team/app?x",
        "https://github.com/team/app\nhttps://github.com/team/b",
    ] {
        assert!(repository(url).is_err());
    }
}

#[test]
fn loads_only_the_origin_pull_with_checks_reviews_and_inline_feedback() {
    let (dir, target, gh) = fixture();
    let mut fork = pull();
    fork["headRepository"]["nameWithOwner"] = json!("fork/app");
    let mut other = pull();
    other["headRefName"] = json!("other");
    respond(&dir, "abc", json!([fork, other, pull()]));
    let (snapshot, _) = gh.inspect(&target, None).expect("pull request");
    assert_eq!(snapshot.head, target.tree.start);
    let pr = snapshot.pr.expect("same origin pull");
    assert_eq!(pr.url, "https://github.com/team/app/pull/19");
    assert_eq!(pr.head, "abc");
    assert_eq!(
        pr.checks
            .iter()
            .map(|c| c.state.as_str())
            .collect::<Vec<_>>(),
        ["FAILURE", "IN_PROGRESS", "PENDING"]
    );
    assert_eq!(
        pr.checks[0].url.as_deref(),
        Some("https://ci.example.com/tests")
    );
    assert!(pr.checks[2].url.is_none());
    assert_eq!(
        pr.comments
            .iter()
            .map(|c| c.body.as_str())
            .collect::<Vec<_>>(),
        ["Inline", "Review", "Issue comment"]
    );
    assert_eq!(pr.comments[0].location.as_deref(), Some("src/file.rs:4"));
}

#[test]
fn creation_requires_pushed_head_and_an_unchanged_branch_without_an_open_pull() {
    let (dir, target, gh) = fixture();
    respond(&dir, "old", json!([]));
    let (reviewed, _) = gh.inspect(&target, None).expect("branch");
    let create = || gh.create(&target, &reviewed, "main", "--title", "@file\n{repo}", true);
    assert!(create().is_err());
    respond(&dir, &reviewed.head, json!([pull()]));
    assert!(create().is_err());
    respond_as(&dir, &reviewed.head, json!([]), "someone_else");
    assert!(create().is_err());
    respond(&dir, &reviewed.head, json!([]));
    assert!(!dir.path().join("writes").exists());
    assert_eq!(
        create().expect("draft"),
        "https://github.com/team/app/pull/42"
    );
    git(&target.root, &["commit", "--allow-empty", "-m", "changed"]);
    assert!(create().is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("writes")).expect("one creation"),
        "api\0repos/team/app/pulls\0--hostname\0github.com\0-X\0POST\0-f\0head=globe/task\0-f\0base=main\0-f\0title=--title\0-f\0body=@file\n{repo}\0-F\0draft=true\0"
    );
}

#[test]
fn comments_target_only_the_reviewed_open_pull_and_keep_user_text_literal() {
    let (dir, target, gh) = fixture();
    respond(&dir, "abc", json!([pull()]));
    let (reviewed, _) = gh.inspect(&target, None).expect("pull request");
    let comment = || gh.comment(&target, &reviewed, "@file \n $(false)");
    for (key, new) in [
        ("headRefOid", json!("new")),
        ("number", json!(20)),
        ("baseRefName", json!("release")),
    ] {
        let mut changed = pull();
        changed[key] = new;
        respond(&dir, "abc", json!([changed]));
        assert!(comment().is_err());
    }
    respond(&dir, "abc", json!([]));
    assert!(comment().is_err());
    respond_as(&dir, "abc", json!([pull()]), "someone_else");
    assert!(comment().is_err());
    respond(&dir, "abc", json!([pull()]));
    assert!(!dir.path().join("writes").exists());
    comment().expect("post comment");
    git(
        &target.root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/other/app",
        ],
    );
    assert!(comment().is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("writes")).expect("one comment"),
        "api\0repos/team/app/issues/19/comments\0--hostname\0github.com\0-X\0POST\0-f\0body=@file \n $(false)\0"
    );
}

#[test]
fn a_review_requires_an_identifiable_github_account() {
    let (dir, target, gh) = fixture();
    for name in ["", "two names"] {
        respond_as(&dir, &target.tree.start, json!([]), name);
        assert!(gh.inspect(&target, None).is_err());
    }
    respond_as(&dir, &target.tree.start, json!([]), "mona_acme");
    let (reviewed, _) = gh.inspect(&target, None).expect("signed in");
    assert_eq!(reviewed.viewer, "mona_acme");
}

#[test]
fn partial_graphql_results_cannot_authorize_publication() {
    let (dir, target, gh) = fixture();
    respond(&dir, &target.tree.start, json!([]));
    let (reviewed, _) = gh.inspect(&target, None).expect("read branch");
    let path = dir.path().join("response");
    let mut partial: Value =
        serde_json::from_slice(&fs::read(&path).expect("response")).expect("json");
    partial["errors"] = json!([{"message":"private details"}]);
    fs::write(&path, partial.to_string()).expect("partial response");
    let error = gh
        .create(&target, &reviewed, "main", "Title", "body", false)
        .expect_err("partial response");
    assert!(!error.contains("private details"));
    assert!(!dir.path().join("writes").exists());
}

#[test]
fn stalled_and_oversized_cli_responses_are_stopped() {
    use super::bounded;
    use std::{process::Command, time::Duration};
    let error = bounded(
        Command::new("/bin/sleep").arg("5"),
        "test",
        Duration::from_millis(30),
    )
    .expect_err("timeout");
    assert!(error.contains("timed out"));
    let error = bounded(
        Command::new("/bin/dd").args(["if=/dev/zero", "bs=1048576", "count=17"]),
        "test",
        Duration::from_secs(30),
    )
    .expect_err("limit");
    assert!(error.contains("exceeds"));
}

#[test]
fn a_list_of_threads_learns_what_became_of_each_pushed_branch() {
    let (dir, target, gh) = fixture();
    let project = &target.project;
    let names = ["globe/task", "globe/merged", "globe/fork", "globe/never"];
    let asked = names.map(|name| (name.to_owned(), false));
    assert!(super::requests::pushed(project, &asked).is_empty());
    // GitHub deletes a branch after the merge, and Git can forget it then.
    let known = [("globe/task".to_owned(), true)];
    assert_eq!(super::requests::pushed(project, &known), ["globe/task"]);
    for branch in ["globe/task", "globe/merged", "globe/fork", "main"] {
        let reference = format!("refs/remotes/origin/{branch}");
        git(project, &["update-ref", &reference, "HEAD"]);
    }
    let pushed = super::requests::pushed(project, &asked);
    assert_eq!(pushed, names[..3]);

    let pull = |number: u64, state: &str, from: &str, rollup: Value| {
        json!({"number":number,"state":state,"isDraft":false,"headRefOid":"abc",
            "headRepository":{"nameWithOwner":from},
            "commits":{"nodes":[{"commit":{"statusCheckRollup":rollup}}]}})
    };
    let failed = json!({"state":"FAILURE","contexts":{"nodes":[
        {"name":"test","conclusion":"FAILURE"},
        {"name":"lint","conclusion":"SUCCESS"},
        {"name":"slow","conclusion":null},
        {"context":"ci/deploy","state":"ERROR"}]}});
    let response = json!({"data":{"repository":{"nameWithOwner":"Team/App",
        // The newer one was given up, and work goes on in the older one.
        "b0":{"nodes":[pull(9, "CLOSED", "team/app", Value::Null), pull(7, "OPEN", "team/app", failed)]},
        "b1":{"nodes":[pull(5, "MERGED", "team/app", json!({"state":"SUCCESS","contexts":{"nodes":[]}}))]},
        "b2":{"nodes":[pull(3, "OPEN", "someone/app", Value::Null)]}}}});
    fs::write(dir.path().join("response"), response.to_string()).expect("response");
    let found = gh.requests(project, &pushed).expect("requests");
    let failed = ["test", "ci/deploy"].map(str::to_owned).to_vec();
    assert_eq!(
        found["globe/task"],
        Some(PullRequest {
            number: 7,
            stage: Stage::Open,
            checks: Checks::Failed(failed),
            head: "abc".into(),
        })
    );
    let merged = found["globe/merged"].as_ref().expect("merged");
    assert_eq!(
        (merged.stage, &merged.checks),
        (Stage::Merged, &Checks::Passed)
    );
    assert_eq!(found["globe/fork"], None, "that is somebody else's");
    assert_eq!(found.len(), 3, "nobody asked about the last one");
    // A name is a value beside the question, and not a part of it.
    let asked = fs::read_to_string(dir.path().join("asked")).expect("asked");
    let (question, values) = asked.split_once("owner=team").expect("both");
    assert!(!question.contains("globe/"), "{question}");
    assert!(values.contains("b1=globe/merged"), "{values}");
}
