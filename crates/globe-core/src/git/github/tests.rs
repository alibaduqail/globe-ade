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
    case "$6" in *'query StackBase('*)
      test "$8" = owner=team
      test "${10}" = name=app
      test "${12}" = branch=foundation
      cat "$dir/base"
      exit
    esac
    case "$6" in *'query ListPulls('*|*'query SearchPulls('*)
      test "$8" = owner=team
      test "${10}" = name=app
      printf '%s\n' "$@" > "$dir/list-read"
      cat "$dir/response"
      exit
    esac
    case "$6" in *'pullRequest(number:'*)
      test "$8" = owner=team
      test "${10}" = name=app
      test "${11}" = -F
      test "${12}" = number=19
      printf '%s' "$6" > "$dir/watch"
      cat "$dir/response"
      exit
    esac
    case "$6" in query=mutation*)
      printf '%s\0' "$@" >> "$dir/writes"
      cat "$dir/result"
      exit
    esac
    case "$6" in
      *'fragment pulls'*) printf '%s\n' "$@" > "$dir/asked" ;;
      *'viewer { login }'*)
        test "$8" = owner=team
        test "${10}" = name=app
        test "${12}" = branch=globe/task
        test "${14}" = qualified=refs/heads/globe/task
        ;;
      *) exit 1 ;;
    esac
    cat "$dir/response"
    ;;
  repos/team/app/pulls/19/files\?*)
    printf '%s' "$2" > "$dir/files-read"
    cat "$dir/files"
    ;;
  repos/team/app/actions/runs/7428888999/jobs\?*)
    test "$#" = 4
    cat "$dir/jobs"
    ;;
  repos/team/app/actions/jobs/123/logs)
    test "$#" = 4
    printf '%s' "$2" > "$dir/ci-read"
    cat "$dir/log"
    ;;
  repos/team/app/pulls/19/merge-async)
    test "$5" = -X
    test "$6" = PUT
    printf '%s\0' "$@" >> "$dir/writes"
    cat "$dir/result"
    ;;
  repos/team/app/stacks|repos/team/app/stacks/9/add)
    test "$5" = -X
    test "$6" = POST
    printf '%s\0' "$@" >> "$dir/writes"
    cat "$dir/result"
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
        "nameWithOwner":"Team/App", "viewerPermission":"WRITE",
        "mergeCommitAllowed":false,"squashMergeAllowed":true,"rebaseMergeAllowed":false,
        "ref":{"target":{"oid":sha}},
        "pullRequests":{"pageInfo":{"hasNextPage":false},"nodes":pulls}
    }}});
    fs::write(dir.path().join("response"), value.to_string()).expect("response");
}

fn pull() -> Value {
    json!({
        "id":"PR_test", "number":19,"title":"Draft", "baseRefName":"main", "baseRefOid":"base",
        "state":"OPEN","isDraft":false,"viewerDidAuthor":false,"viewerCanUpdate":true,
        "viewerCanClose":true,"viewerCanReopen":false,"mergeStateStatus":"CLEAN",
        "changedFiles":1,"additions":1,"deletions":1,
        "headRefName":"globe/task","headRepository":{"nameWithOwner":"team/app"},"headRefOid":"abc",
        "comments":{"nodes":[{"author":{"login":"sam"},"body":"Issue comment","createdAt":"2026-01-01T00:00:00Z"}]},
        "reviews":{"nodes":[{"author":{"login":"max"},"body":"Review","createdAt":"2026-01-01T01:00:00Z"},{"body":""}]},
        "reviewThreads":{"nodes":[{"id":"RT_1","path":"src/file.rs","line":null,"originalLine":4,
            "isResolved":false,"isOutdated":false,"viewerCanResolve":true,"viewerCanReply":true,
            "comments":{"nodes":[{"id":"RC_1","author":null,"body":"Inline","createdAt":"2026-01-01T02:00:00Z"}]}}]},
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

mod merges;

#[test]
fn prepared_agent_actions_stop_at_changed_heads_and_require_a_live_approval() {
    use super::{Action, Mutation, Verdict};
    let (dir, target, gh) = fixture();
    let workspace = crate::git::Workspace::Worktree(target.clone());
    let reader = gh.reader(&workspace, None).unwrap();
    let mut pr = pull();
    pr["headRefOid"] = json!("a".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    let update = |pr: &Value| {
        fs::write(dir.path().join("response"),json!({"data":{"viewer":{"login":"reviewer"},"repository":{"nameWithOwner":"Team/App","pullRequest":pr}}}).to_string()).unwrap();
    };
    update(&pr);
    let proposed = reader.pull(Some(19), true).unwrap();
    let consent = || {
        proposed
            .approval(Mutation::Change(Action::Review(
                Verdict::Approve,
                "Reviewed".into(),
            )))
            .unwrap()
    };
    assert!(proposed.send(consent(), || false).is_err());
    let mut changed = pr.clone();
    changed["headRefOid"] = json!("b".repeat(40));
    changed["commits"]["nodes"][0]["commit"]["oid"] = changed["headRefOid"].clone();
    update(&changed);
    let now = reader.pull(Some(19), true).unwrap();
    assert!(now.send(consent(), || true).is_err());
    assert!(!dir.path().join("writes").exists());
    update(&pr);
    fs::write(
        dir.path().join("result"),
        r#"{"data":{"addPullRequestReview":{"pullRequestReview":{"id":"approved"}}}}"#,
    )
    .unwrap();
    let current = reader.pull(Some(19), true).unwrap();
    current.send(consent(), || true).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("writes"))
            .unwrap()
            .matches("event=APPROVE")
            .count(),
        1
    );
}

#[test]
fn inline_review_uses_the_published_file_side_and_head_and_rejects_a_changed_patch() {
    use super::{Action, ReviewLine};
    let (dir, target, gh) = fixture();
    respond(&dir, "abc", json!([pull()]));
    let (snapshot, _) = gh.inspect(&target, None).unwrap();
    let line = ReviewLine {
        page: 0,
        path: "src/a.rs".into(),
        before: false,
        number: 7,
        row: 2,
        quote: "+new".into(),
    };
    let comment = Action::Inline(line, "Please test this.".into());
    let apply = || gh.apply(&target, &snapshot, &comment);
    let write = |patch: &str| {
        fs::write(dir.path().join("files"),json!([{"filename":"src/a.rs","status":"modified","additions":1,"deletions":1,"patch":patch}]).to_string()).unwrap()
    };
    write("@@ -7 +7 @@\n-old\n+other");
    assert!(apply().is_err());
    assert!(!dir.path().join("writes").exists());
    write("@@ -7 +7 @@\n-old\n+new");
    fs::write(
        dir.path().join("result"),
        r#"{"data":{"addPullRequestReview":{"pullRequestReview":{"id":"review"}}}}"#,
    )
    .unwrap();
    apply().unwrap();
    let calls = fs::read_to_string(dir.path().join("writes")).unwrap();
    for field in [
        "head=abc\0",
        "path=src/a.rs\0",
        "side=RIGHT\0",
        "-F\0line=7\0",
        "body=Please test this.\0",
    ] {
        assert!(calls.contains(field));
    }
}

#[test]
fn inspection_never_reads_a_different_repository_or_follows_an_untrusted_job_link() {
    let (dir, target, gh) = fixture();
    let workspace = crate::git::Workspace::Worktree(target.clone());
    assert!(gh.reader(&workspace, Some("fork/app")).is_err());
    assert!(!dir.path().join("watch").exists());
    let reader = gh.reader(&workspace, Some("Team/App")).unwrap();
    let mut pr = pull();
    pr["headRefOid"] = json!("a".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    let check =
        &mut pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0];
    check["checkSuite"] = json!({"app":{"slug":"github-actions"},"workflowRun":{"url":"https://github.com/team/app/actions/runs/7428888999"}});
    check["detailsUrl"] = json!("https://github.com/fork/app/actions/runs/7428888999/job/123");
    let respond = |pr: &Value| {
        fs::write(
            dir.path().join("response"),
            json!({"data":{"repository":{"nameWithOwner":"Team/App","pullRequest":pr}}})
                .to_string(),
        )
        .unwrap();
    };
    respond(&pr);
    let detail = reader.pull(Some(19), false).unwrap();
    assert!(detail.log(0).is_err());
    assert!(!dir.path().join("ci-read").exists());
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0]["detailsUrl"] =
        json!("https://github.com/team/app/actions/runs/7428888999/job/123?pr=19");
    respond(&pr);
    fs::write(dir.path().join("log"), "failed assertion").unwrap();
    let detail = reader.pull(Some(19), false).unwrap();
    assert_eq!(detail.log(0).unwrap(), "failed assertion");
    assert!(detail.log(1).is_err());
    assert!(detail.log(999).is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("ci-read")).unwrap(),
        "repos/team/app/actions/jobs/123/logs"
    );
    fs::write(dir.path().join("response"),json!({"data":{"viewer":{"login":"me"},"repository":{"nameWithOwner":"team/app","pullRequests":{"nodes":[pr]}}}}).to_string()).unwrap();
    reader.list("open", 20, Some("opaque")).unwrap();
    assert!(
        fs::read_to_string(dir.path().join("list-read"))
            .unwrap()
            .contains("after=opaque")
    );
    assert!(!dir.path().join("writes").exists());
}

#[test]
fn watching_by_number_reads_only_the_configured_repository_and_the_latest_external_feedback() {
    let (dir, target, gh) = fixture();
    let mut pr = pull();
    assert_eq!(super::origin_name(&target.project).unwrap(), "team/app");
    assert!(!dir.path().join("watch").exists());
    pr["headRepository"]["nameWithOwner"] = json!("fork/app");
    pr["headRefOid"] = json!("a".repeat(40));
    pr["mergeable"] = json!("CONFLICTING");
    pr["mergeStateStatus"] = json!("DIRTY");
    pr["isInMergeQueue"] = json!(false);
    pr["reviewDecision"] = json!("CHANGES_REQUESTED");
    pr["comments"]["nodes"] = json!([
        {"id":"issue","author":{"login":"someone"},"createdAt":"2026-01-01T03:00:00Z"},
        {"id":"own","author":{"login":"Reviewer"},"createdAt":"2026-01-01T08:00:00Z"},
        {"id":"hidden","isMinimized":true,"author":{"login":"spammer"},"createdAt":"2026-01-01T09:00:00Z"}
    ]);
    pr["reviews"]["nodes"] = json!([
        {"id":"review","author":{"login":"max"},"submittedAt":"2026-01-01T04:00:00Z","state":"CHANGES_REQUESTED"}
    ]);
    pr["reviewThreads"]["nodes"][0]["comments"]["nodes"] = json!([
        {"id":"inline","author":{"login":"sam"},"createdAt":"2026-01-01T05:00:00Z"}
    ]);
    let mut response = json!({"data":{"viewer":{"login":"reviewer"},"repository":{"nameWithOwner":"Team/App","pullRequest":pr}}});
    let read = |response: &Value| {
        fs::write(dir.path().join("response"), response.to_string()).unwrap();
        gh.watch_status(&target.project, 19)
    };
    let status = read(&response).unwrap();
    assert_eq!(status.url, "https://github.com/Team/App/pull/19");
    assert_eq!(status.stage, Stage::Open);
    assert_eq!(status.head, "a".repeat(40));
    assert_eq!(status.mergeable, Some(false));
    assert_eq!(status.checks, Checks::Failed(vec!["Tests".into()]));
    assert_eq!(status.feedback_id.as_deref(), Some("inline"));
    assert_eq!(status.review_decision.as_deref(), Some("CHANGES_REQUESTED"));
    let pr = &mut response["data"]["repository"]["pullRequest"];
    pr["reviewThreads"]["nodes"] = json!([]);
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"] = json!("PENDING");
    pr["mergeable"] = json!("MERGEABLE");
    pr["mergeStateStatus"] = json!("CLEAN");
    pr["isInMergeQueue"] = json!(true);
    pr["mergeQueueEntry"] = json!({"state":"QUEUED"});
    let status = read(&response).unwrap();
    assert_eq!(status.checks, Checks::Running);
    assert_eq!(status.mergeable, Some(true));
    assert!(status.in_merge_queue);
    assert_eq!(status.queue_state.as_deref(), Some("QUEUED"));
    assert_eq!(status.feedback_id.as_deref(), Some("review"));
    assert!(!dir.path().join("writes").exists());
    assert!(
        fs::read_to_string(dir.path().join("watch"))
            .unwrap()
            .starts_with("query=query")
    );
    response["data"]["viewer"]["login"] = json!("two names");
    assert!(read(&response).is_err());
    response["data"]["viewer"]["login"] = json!("reviewer");
    response["data"]["repository"]["pullRequest"]["number"] = json!(20);
    assert!(read(&response).is_err());
    response["data"]["repository"]["pullRequest"]["number"] = json!(19);
    response["data"]["repository"]["nameWithOwner"] = json!("someone-else/app");
    assert!(read(&response).is_err());
    response["data"]["repository"]["nameWithOwner"] = json!("team/app");
    response["errors"] = json!([{"message":"must not leak"}]);
    assert!(!read(&response).unwrap_err().contains("must not leak"));
    assert!(gh.watch_status(&target.project, 0).is_err());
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
fn selected_repository_pull_request_rechecks_the_branch_before_publishing() {
    use crate::git::Workspace;
    let (dir, target, gh) = fixture();
    git(&target.root, &["switch", "-c", "another"]);
    git(&target.project, &["switch", "globe/task"]);
    let root = target.project.canonicalize().unwrap();
    let scope = Workspace::repository(&root).unwrap();
    respond(&dir, &target.tree.start, json!([]));
    assert!(gh.inspect(Workspace::Project(root.clone()), None).is_err());
    let (reviewed, _) = gh.inspect(&scope, None).unwrap();
    assert_eq!(reviewed.repo, "team/app");
    assert_eq!(reviewed.branch, "globe/task");
    let publish = || gh.create(&scope, &reviewed, "main", "Fix", "Summary", false);
    git(&root, &["switch", "main"]);
    assert!(publish().is_err());
    assert!(!dir.path().join("writes").exists());
    git(&root, &["switch", "globe/task"]);
    assert_eq!(publish().unwrap(), "https://github.com/team/app/pull/42");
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
fn reviews_and_merges_are_bound_to_the_published_commit_and_the_current_permissions() {
    use super::{Action, Merge, Verdict};
    let (dir, target, gh) = fixture();
    let mut pr = pull();
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = Value::Null;
    respond(&dir, "abc", json!([pr]));
    let (snapshot, _) = gh.inspect(&target, None).unwrap();
    let apply = |action: Action| gh.apply(&target, &snapshot, &action);
    let review = || Action::Review(Verdict::RequestChanges, "@path\n{repo}".into());
    let merge = || Action::Merge(super::MergePlan::Now(Merge::Squash));
    for (key, value) in [
        ("number", json!(998)),
        ("baseRefOid", json!("changed")),
        ("headRefOid", json!("changed")),
        ("id", json!("other")),
        ("isDraft", json!(true)),
    ] {
        let mut changed = pr.clone();
        changed[key] = value;
        respond(&dir, "abc", json!([changed]));
        assert!(apply(merge()).is_err());
        assert!(apply(review()).is_err());
    }
    let mut changed = pr.clone();
    changed["viewerDidAuthor"] = json!(true);
    changed["mergeStateStatus"] = json!("BLOCKED");
    respond(&dir, "abc", json!([changed]));
    assert!(apply(merge()).is_err());
    assert!(apply(review()).is_err());
    respond(&dir, "abc", json!([pr]));
    assert!(apply(Action::Merge(super::MergePlan::Now(Merge::Rebase))).is_err());
    respond_as(&dir, "abc", json!([pr]), "another-account");
    assert!(apply(review()).is_err());
    assert!(apply(merge()).is_err());
    respond(&dir, "abc", json!([pr]));
    assert!(apply(Action::Review(Verdict::RequestChanges, " ".into())).is_err());
    assert!(!dir.path().join("writes").exists());
    let result = dir.path().join("result");
    fs::write(
        &result,
        r#"{"data":{"addPullRequestReview":{"pullRequestReview":{"id":"review"}}}}"#,
    )
    .unwrap();
    apply(review()).unwrap();
    fs::write(&result, r#"{"data":{"mergePullRequest":{"pullRequest":{"id":"PR_test","state":"MERGED","isDraft":false}}}}"#).unwrap();
    apply(merge()).unwrap();
    let calls = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert!(calls.contains("commitOID:$head"));
    assert!(calls.contains("expectedHeadOid:$head"));
    assert_eq!(calls.matches("head=abc\0").count(), 2);
    assert_eq!(calls.matches("id=PR_test\0").count(), 2);
    assert!(calls.contains("event=REQUEST_CHANGES\0"));
    assert!(calls.contains("body=@path\n{repo}\0"));
    assert!(calls.contains("method=SQUASH\0"));
}

#[test]
fn the_review_thread_must_still_be_current_before_a_reply_or_a_resolution() {
    use super::Action;
    let (dir, target, gh) = fixture();
    respond(&dir, "abc", json!([pull()]));
    let (snapshot, _) = gh.inspect(&target, None).unwrap();
    let note = &snapshot.pr.as_ref().unwrap().comments[0];
    let thread = note.thread.as_ref().unwrap();
    let resolve = || gh.apply(&target, &snapshot, &Action::Toggle(thread.clone()));
    let reply = || {
        gh.apply(
            &target,
            &snapshot,
            &Action::Reply(thread.clone(), "Handled".into()),
        )
    };
    let mut changed = pull();
    changed["reviewThreads"]["nodes"][0]["comments"]["nodes"][0]["id"] = json!("new");
    respond(&dir, "abc", json!([changed]));
    assert!(resolve().is_err());
    assert!(reply().is_err());
    assert!(!dir.path().join("writes").exists());
    respond(&dir, "abc", json!([pull()]));
    let result = dir.path().join("result");
    fs::write(
        &result,
        r#"{"data":{"addPullRequestReviewThreadReply":{"comment":{"id":"new"}}}}"#,
    )
    .unwrap();
    reply().unwrap();
    fs::write(
        &result,
        r#"{"data":{"resolveReviewThread":{"thread":{"id":"RT_1","isResolved":true}}}}"#,
    )
    .unwrap();
    resolve().unwrap();
    let calls = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert!(calls.contains("body=Handled\0"));
    assert_eq!(calls.matches("id=RT_1\0").count(), 2);
}

#[test]
fn changing_draft_status_and_closing_require_the_reviewed_state_and_an_acknowledgement() {
    use super::Action;
    let (dir, target, gh) = fixture();
    let path = dir.path().join("result");
    let mut pr = pull();
    respond(&dir, "abc", json!([pr]));
    let (open, _) = gh.inspect(&target, None).unwrap();
    assert!(open.pr.as_ref().unwrap().access.merge.plans.is_empty());
    assert!(gh.apply(&target, &open, &Action::Ready).is_err());
    assert!(!dir.path().join("writes").exists());
    fs::write(&path,r#"{"data":{"convertPullRequestToDraft":{"pullRequest":{"id":"PR_test","state":"OPEN","isDraft":true}}}}"#).unwrap();
    gh.apply(&target, &open, &Action::Draft).unwrap();
    pr["isDraft"] = json!(true);
    respond(&dir, "abc", json!([pr]));
    assert!(gh.apply(&target, &open, &Action::Close).is_err());
    let (draft, _) = gh.inspect(&target, None).unwrap();
    fs::write(&path,r#"{"data":{"markPullRequestReadyForReview":{"pullRequest":{"id":"PR_test","state":"OPEN","isDraft":false}}}}"#).unwrap();
    gh.apply(&target, &draft, &Action::Ready).unwrap();
    respond(&dir, "abc", json!([pull()]));
    fs::write(&path,r#"{"errors":[{"message":"secret"}],"data":{"closePullRequest":{"pullRequest":{"id":"PR_test","state":"CLOSED"}}}}"#).unwrap();
    let error = gh.apply(&target, &open, &Action::Close).unwrap_err();
    assert!(!error.contains("secret"));
    let calls = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert_eq!(calls.matches("convertPullRequestToDraft").count(), 1);
    assert_eq!(calls.matches("markPullRequestReadyForReview").count(), 1);
    assert_eq!(calls.matches("closePullRequest").count(), 1);
}

#[test]
fn closed_pull_requests_can_be_reopened_only_at_the_same_branch_tip() {
    use super::{Action, Stage};
    let (dir, target, gh) = fixture();
    let mut pr = pull();
    pr["state"] = json!("CLOSED");
    pr["headRefOid"] = json!(target.tree.start);
    pr["viewerCanReopen"] = json!(true);
    respond(&dir, &target.tree.start, json!([]));
    let path = dir.path().join("response");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    data["data"]["repository"]["recent"] = json!({"nodes":[pr]});
    fs::write(&path, data.to_string()).unwrap();
    let (snapshot, _) = gh.inspect(&target, None).unwrap();
    assert_eq!(snapshot.pr.as_ref().unwrap().stage, Stage::Closed);
    let reopen = || gh.apply(&target, &snapshot, &Action::Reopen);
    fs::write(
        dir.path().join("result"),
        r#"{"data":{"reopenPullRequest":{"pullRequest":{"id":"PR_test","state":"OPEN"}}}}"#,
    )
    .unwrap();
    reopen().unwrap();
    data["data"]["repository"]["recent"]["nodes"][0]["headRefOid"] = json!("different");
    fs::write(&path, data.to_string()).unwrap();
    assert!(reopen().is_err());
    assert!(gh.inspect(&target, None).unwrap().0.pr.is_none());
    let calls = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert_eq!(calls.matches("reopenPullRequest").count(), 1);
}

#[test]
fn published_patches_stay_on_the_reviewed_pr_and_report_missing_lines() {
    let (dir, target, gh) = fixture();
    respond(&dir, "abc", json!([pull()]));
    let (snapshot, _) = gh.inspect(&target, None).unwrap();
    let path = dir.path().join("files");
    let mut file = json!({"filename":"src/a.rs","status":"modified","additions":1,"deletions":1,"patch":"@@ -1 +1 @@\n-old\n+new"});
    fs::write(&path, json!([file]).to_string()).unwrap();
    assert!(gh.files(&target, &snapshot, 1).is_err());
    let files = gh.files(&target, &snapshot, 0).unwrap();
    assert_eq!(files[0].path, "src/a.rs");
    assert!(files[0].complete);
    assert_eq!(
        fs::read_to_string(dir.path().join("files-read")).unwrap(),
        "repos/team/app/pulls/19/files?per_page=20&page=1"
    );
    file["patch"] = json!("@@ -1 +1 @@\n-old");
    fs::write(&path, json!([file]).to_string()).unwrap();
    assert!(!gh.files(&target, &snapshot, 0).unwrap()[0].complete);
    let mut moved = pull();
    moved["headRefOid"] = json!("other");
    respond(&dir, "other", json!([moved]));
    assert!(gh.files(&target, &snapshot, 0).is_err());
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

    let switched = dir.path().join("switch-origin");
    globe_testing::script(
        &switched,
        r#"#!/bin/sh
set -eu
dir=${0%/*}
/usr/bin/git config --file "$dir/project/.git/config" remote.origin.url git@github.com:other/app.git
cat "$dir/response"
"#,
    );
    assert!(Gh(switched).requests(project, &pushed).is_err());
    assert_eq!(super::origin_name(project).unwrap(), "other/app");
}

#[test]
fn an_agent_opening_uses_the_approved_account_workspace_and_pushed_revision() {
    let (dir, target, gh) = fixture();
    let workspace = crate::git::Workspace::Worktree(target.clone());
    let reader = gh.reader(&workspace, None).unwrap();
    let head = super::local(&workspace).unwrap().head;
    let response = |viewer: &str| {
        let data = json!({"data":{"viewer":{"login":viewer},"repository":{"nameWithOwner":"team/app",
          "defaultBranchRef":{"name":"main"},"ref":{"target":{"oid":head}},"pullRequests":{"pageInfo":{"hasNextPage":false},"nodes":[]}
        }}});
        fs::write(dir.path().join("response"), data.to_string()).unwrap();
    };
    response("alex");
    let opening = reader.opening().unwrap();
    assert_eq!(opening.viewer, "alex");
    assert_eq!(opening.default_branch, "main");
    let publish = |accepted| reader.publish(&opening, "main", "Tests", "@file", true, || accepted);
    assert!(publish(false).is_err());
    response("other");
    assert!(publish(true).is_err());
    assert!(!dir.path().join("writes").exists());
    response("alex");
    assert_eq!(
        publish(true).unwrap(),
        "https://github.com/team/app/pull/42"
    );
    git(&target.root, &["commit", "--allow-empty", "-m", "moved"]);
    assert!(publish(true).is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("writes"))
            .unwrap()
            .matches("repos/team/app/pulls\0")
            .count(),
        1
    );
}

#[test]
fn approval_preserves_review_ranges_and_job_ids_from_the_origin_only() {
    use super::{LineComment, Mutation, Verdict};
    let (dir, target, gh) = fixture();
    let reader = gh
        .reader(&crate::git::Workspace::Worktree(target), None)
        .unwrap();
    let mut pr = pull();
    pr["headRefOid"] = json!("a".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    let check =
        &mut pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0];
    check["checkSuite"] = json!({"app":{"slug":"github-actions"},"workflowRun":{"url":"https://github.com/team/app/actions/runs/7428888999"}});
    check["detailsUrl"] = json!("https://github.com/team/app/actions/runs/7428888999/job/123");
    fs::write(dir.path().join("response"),json!({"data":{"viewer":{"login":"sam"},"repository":{"nameWithOwner":"team/app","pullRequest":pr}}}).to_string()).unwrap();
    let inspection = reader.pull(Some(19), true).unwrap();
    assert!(inspection.approval(Mutation::Rerun(vec![124])).is_err());
    let rerun = || inspection.approval(Mutation::Rerun(vec![123])).unwrap();
    assert!(inspection.send(rerun(), || false).is_err());
    let review = inspection
        .approval(Mutation::Review(
            Verdict::Comment,
            "See line".into(),
            vec![LineComment {
                path: "src/app.rs".into(),
                line: 12,
                start: Some(9),
                before: true,
                body: "@file\n{repo}".into(),
            }],
        ))
        .unwrap();
    fs::write(
        dir.path().join("result"),
        r#"{"data":{"addPullRequestReview":{"pullRequestReview":{"id":"approved"}}}}"#,
    )
    .unwrap();
    assert!(!dir.path().join("writes").exists());
    inspection.send(review, || true).unwrap();
    inspection.send(rerun(), || true).unwrap();
    let written = fs::read_to_string(dir.path().join("writes")).unwrap();
    for literal in [
        "side:LEFT",
        "startLine:9,startSide:LEFT",
        "commitOID:$head",
        "-f\0path0=src/app.rs\0",
        "-f\0text0=@file\n{repo}\0",
        "repos/team/app/actions/jobs/123/rerun\0",
    ] {
        assert!(written.contains(literal), "no {literal:?} in {written:?}");
    }
}

#[test]
fn a_browsed_pull_requires_the_reviewed_account_before_posting() {
    use super::Mutation;
    let (dir, target, gh) = fixture();
    let reader = gh
        .reader(&crate::git::Workspace::Worktree(target), None)
        .unwrap();
    let mut pr = pull();
    pr["headRefName"] = json!("other/branch");
    pr["headRefOid"] = json!("a".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    let respond = |viewer: &str| {
        fs::write(
            dir.path().join("response"),
            json!({"data":{"viewer":{"login":viewer},"repository":{
                "nameWithOwner":"Team/App","pullRequest":pr
            }}})
            .to_string(),
        )
        .unwrap();
    };
    respond("two names");
    assert!(reader.snapshot(19).is_err());
    respond("mona_acme");
    let selected = reader.snapshot(19).expect("browsed pull");
    assert_eq!(selected.viewer, "mona_acme");
    let review = reader.reviewed(&selected).expect("same review");
    fs::write(
        dir.path().join("files"),
        json!([{"filename":"src/a.rs","status":"modified","additions":1,"deletions":1,
            "patch":"@@ -7 +7 @@\n-old\n+new"}])
        .to_string(),
    )
    .unwrap();
    let comment = || reader.update(&selected, Mutation::Comment("Reviewed.".into()), false);
    respond("another-account");
    assert!(review.files(0).is_err());
    assert!(comment().is_err());
    assert!(!dir.path().join("writes").exists());
    respond("mona_acme");
    assert_eq!(review.files(0).unwrap()[0].path, "src/a.rs");
    comment().expect("same account");
    assert_eq!(
        fs::read_to_string(dir.path().join("writes")).expect("one comment"),
        "api\0repos/team/app/issues/19/comments\0--hostname\0github.com\0-X\0POST\0-f\0body=Reviewed.\0"
    );
}

#[test]
fn searching_outside_the_checked_out_branch_stays_on_this_origin() {
    use super::Filter;
    let (dir, target, gh) = fixture();
    let workspace = crate::git::Workspace::Worktree(target.clone());
    let reader = gh.reader(&workspace, None).unwrap();
    let mut pr = pull();
    pr["headRefName"] = json!("fix/menu");
    pr["headRefOid"] = json!("a".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    let respond = |repo: &str, pr: &Value| {
        let mut value = pr.clone();
        value["repository"] = json!({"nameWithOwner":repo});
        fs::write(
            dir.path().join("response"),
            json!({"data":{"viewer":{"login":"sam"},
            "repository":{"nameWithOwner":"Team/App","pullRequest":value},
            "search":{"pageInfo":{"hasNextPage":true,"endCursor":"next"},"nodes":[value]}}})
            .to_string(),
        )
        .unwrap();
    };
    assert!(reader.search(Filter::Open, "repo:other/app", None).is_err());
    assert!(!dir.path().join("list-read").exists());
    respond("other/app", &pr);
    assert!(reader.search(Filter::Open, "menu", None).is_err());
    respond("Team/App", &pr);
    let matches = reader
        .search(Filter::Reviewing, "menu", Some("cursor"))
        .unwrap();
    assert_eq!(matches.items[0].number, 19);
    assert_eq!(matches.next.as_deref(), Some("next"));
    let fields = fs::read_to_string(dir.path().join("list-read")).unwrap();
    for part in [
        "repo:team/app",
        "review-requested:@me",
        "menu",
        "after=cursor",
    ] {
        assert!(fields.contains(part));
    }
    let selected = reader.snapshot(19).unwrap();
    assert_eq!(selected.branch, "fix/menu");
    assert_eq!(super::local(&workspace).unwrap().branch, "globe/task");
    pr["headRefOid"] = json!("b".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    respond("Team/App", &pr);
    assert!(reader.reviewed(&selected).is_err());
    assert!(!dir.path().join("writes").exists());
}

#[test]
fn a_group_rerun_covers_exactly_the_reviewed_failures_or_sends_nothing() {
    use super::Mutation;
    let (dir, target, gh) = fixture();
    let reader = gh
        .reader(&crate::git::Workspace::Worktree(target), None)
        .unwrap();
    let mut pr = pull();
    pr["headRefOid"] = json!("a".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    let checks = &mut pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let run = "https://github.com/team/app/actions/runs/7428888999";
    for (index, job) in [123, 124].into_iter().enumerate() {
        checks[index]["status"] = json!("COMPLETED");
        checks[index]["conclusion"] = json!("FAILURE");
        checks[index]["checkSuite"] =
            json!({"app":{"slug":"github-actions"},"workflowRun":{"url":run}});
        checks[index]["detailsUrl"] = json!(format!("{run}/job/{job}"));
    }
    fs::write(dir.path().join("response"),json!({"data":{"viewer":{"login":"sam"},"repository":{"nameWithOwner":"team/app","pullRequest":pr}}}).to_string()).unwrap();
    let inspection = reader.pull(Some(19), true).unwrap();
    let approve = || {
        inspection
            .approval(Mutation::Rerun(vec![123, 124]))
            .unwrap()
    };
    let jobs = |extra: &str| {
        fs::write(dir.path().join("jobs"),json!({"total_count":3,"jobs":[
        {"id":123,"conclusion":"failure"},{"id":124,"conclusion":"failure"},{"id":125,"conclusion":extra}
    ]}).to_string()).unwrap()
    };
    jobs("failure");
    assert!(inspection.send(approve(), || true).is_err());
    assert!(!dir.path().join("writes").exists());
    jobs("success");
    inspection.send(approve(), || true).unwrap();
    let written = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert_eq!(written.matches("POST").count(), 1);
    assert!(written.contains("repos/team/app/actions/runs/7428888999/rerun-failed-jobs"));
}

#[test]
fn title_labels_and_reviewers_stay_with_the_selected_pull_and_account() {
    use super::Mutation;
    let (dir, target, gh) = fixture();
    let reader = gh
        .reader(&crate::git::Workspace::Worktree(target), None)
        .unwrap();
    let mut pr = pull();
    pr["headRefOid"] = json!("a".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    pr["viewerCanLabel"] = json!(true);
    pr["labels"] = json!({"nodes":[{"name":"needs review"}]});
    pr["reviewRequests"] =
        json!({"nodes":[{"requestedReviewer":{"organization":{"login":"team"},"slug":"design"}}]});
    let respond = |pr: &Value| {
        fs::write(dir.path().join("response"),json!({"data":{"viewer":{"login":"sam"},"repository":{"nameWithOwner":"team/app","pullRequest":pr}}}).to_string()).unwrap()
    };
    respond(&pr);
    let selected = reader.snapshot(19).unwrap();
    let pr_metadata = &selected.pr.as_ref().unwrap().metadata;
    assert_eq!(pr_metadata.reviewers, ["team/design"]);
    assert_eq!(pr_metadata.labels, ["needs review"]);
    let labels = || reader.update(&selected, Mutation::Labels(vec!["A+B".into()]), false);
    pr["viewerCanLabel"] = json!(false);
    respond(&pr);
    assert!(labels().is_err());
    pr["viewerCanLabel"] = json!(true);
    respond(&pr);
    assert!(
        reader
            .update(
                &selected,
                Mutation::Reviewers(vec!["other/staff".into()]),
                false
            )
            .is_err()
    );
    assert!(!dir.path().join("writes").exists());
    labels().unwrap();
    reader
        .update(&selected, Mutation::RemoveLabel("A+B".into()), false)
        .unwrap();
    reader
        .update(
            &selected,
            Mutation::Reviewers(vec!["alex".into(), "team/design".into()]),
            false,
        )
        .unwrap();
    fs::write(
        dir.path().join("result"),
        r#"{"data":{"updatePullRequest":{"pullRequest":{"id":"PR_test"}}}}"#,
    )
    .unwrap();
    reader
        .update(
            &selected,
            Mutation::Edit {
                title: Some("@title".into()),
                body: None,
            },
            false,
        )
        .unwrap();
    let written = fs::read_to_string(dir.path().join("writes")).unwrap();
    for field in [
        "repos/team/app/issues/19/labels\0",
        "-f\0labels[]=A+B\0",
        "/labels/A%2BB\0",
        "repos/team/app/pulls/19/requested_reviewers\0",
        "-f\0reviewers[]=alex\0",
        "-f\0team_reviewers[]=design\0",
        "-f\0title=@title\0",
    ] {
        assert!(written.contains(field), "missing {field} in {written:?}");
    }
    assert!(!written.contains("-f\0body="));
}
