use super::*;
use crate::git::{command::text, github::Gh};
use serde_json::{Value, json};
use std::{ffi::OsStr, fs};
use tempfile::{TempDir, tempdir};

fn fixture() -> (TempDir, Reader, Value) {
    let dir = tempdir().expect("scratch directory");
    let root = dir.path();
    for args in [
        &["init", "-b", "work"][..],
        &["remote", "add", "origin", "git@github.com:team/app.git"],
    ] {
        text(root, &args.iter().map(OsStr::new).collect::<Vec<_>>()).expect("scratch git");
    }
    let program = root.join("gh");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
dir=${0%/*}
test "$1" = api
test "$3" = --hostname
test "$4" = github.com
case "$2:$6" in
  graphql:query=mutation*)
    printf '%s\n' "$@" >> "$dir/writes"
    echo '{"data":{"mergePullRequest":{"pullRequest":{"id":"PR_1","state":"MERGED"}}}}'
    ;;
  graphql:*)
    test "$8" = owner=team
    test "${10}" = name=app
    test "${12}" = number=19
    cat "$dir/response"
    ;;
  *:POST)
    printf '%s\n' "$2" >> "$dir/writes"
    echo '{}'
    ;;
  *) exit 1 ;;
esac
"#,
    );
    let reader = Gh(program)
        .reader(&Workspace::Project(root.to_owned()), Some("team/app"))
        .expect("local account");
    let response = json!({"data":{"viewer":{"login":"reviewer"},"repository":{
        "nameWithOwner":"team/app","viewerPermission":"ADMIN","squashMergeAllowed":true,
        "pullRequest":{
            "id":"PR_1","number":19,"title":"Test the renderer","author":{"login":"sam"},
            "state":"OPEN","isDraft":false,"headRepository":{"nameWithOwner":"sam/app"},
            "headRefName":"feature","headRefOid":"a".repeat(40),
            "baseRefName":"main","baseRefOid":"b".repeat(40),"mergeable":"MERGEABLE",
            "mergeStateStatus":"CLEAN","isInMergeQueue":false,"isMergeQueueEnabled":false,
            "comments":{"nodes":[]},"reviews":{"nodes":[]},"reviewThreads":{"nodes":[]},
            "commits":{"nodes":[{"commit":{"oid":"a".repeat(40),"statusCheckRollup":{
                "state":"SUCCESS","contexts":{"pageInfo":{"hasNextPage":false},"nodes":[]}
            }}}]}
        }
    }}});
    (dir, reader, response)
}

fn reply(dir: &TempDir, response: &Value) {
    fs::write(dir.path().join("response"), response.to_string()).expect("mock response");
}

#[test]
fn channel_readiness_is_shared_but_only_the_local_admin_can_merge_the_reviewed_head() {
    let (dir, reader, mut data) = fixture();
    let head = "a".repeat(40);
    data["data"]["repository"]["viewerPermission"] = json!("READ");
    reply(&dir, &data);
    let pr = channel(&reader, 19).expect("fork PR");
    assert_eq!(pr.author, "sam");
    assert_eq!(pr.url, "https://github.com/team/app/pull/19");
    assert!(pr.can_merge);
    assert!(merge_reviewed(&reader, 19, &head, "main").is_err());
    data["data"]["repository"]["viewerPermission"] = json!("ADMIN");
    data["data"]["repository"]["pullRequest"]["mergeStateStatus"] = json!("BLOCKED");
    reply(&dir, &data);
    assert!(!channel(&reader, 19).expect("blocked").can_merge);
    assert!(merge_reviewed(&reader, 19, &head, "main").is_err());
    data["data"]["repository"]["pullRequest"]["mergeStateStatus"] = json!("CLEAN");
    reply(&dir, &data);
    assert!(merge_reviewed(&reader, 19, &head, "release").is_err());
    assert!(merge_reviewed(&reader, 19, &head[..7], "main").is_err());
    assert!(merge_reviewed(&reader, 19, &"c".repeat(40), "main").is_err());
    let writes = dir.path().join("writes");
    assert!(!writes.exists());
    merge_reviewed(&reader, 19, &head, "main").expect("approved merge");
    let sent = fs::read_to_string(writes).expect("GitHub request");
    assert!(sent.contains("expectedHeadOid:$head"));
    assert!(sent.contains(&format!("head={head}")));
    assert!(sent.contains("method=SQUASH"));
}

#[test]
fn rerun_only_targets_failed_github_actions_on_the_origin_and_reviewed_commit() {
    let (dir, reader, mut data) = fixture();
    let job = |id: u64, conclusion: &str, repo: &str, slug: &str| {
        let run = format!("https://github.com/{repo}/actions/runs/41");
        json!({"name":format!("Job {id}"),"status":"COMPLETED","conclusion":conclusion,
            "detailsUrl":format!("{run}/job/{id}"),
            "checkSuite":{"app":{"slug":slug},"workflowRun":{"url":run}}})
    };
    data["data"]["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = json!({"state":"FAILURE","contexts":{"pageInfo":{"hasNextPage":false},"nodes":[
        job(123, "FAILURE", "team/app", "github-actions"),
        job(124, "SUCCESS", "team/app", "github-actions"),
        job(125, "FAILURE", "sam/app", "github-actions"),
        job(126, "FAILURE", "team/app", "other-ci")
    ]}});
    data["data"]["repository"]["viewerPermission"] = json!("WRITE");
    reply(&dir, &data);
    let pr = channel(&reader, 19).expect("checks");
    assert!(pr.can_rerun);
    assert!(pr.checks.contains("Job 123"));
    assert!(!pr.can_merge);
    assert!(rerun_failed(&reader, &pr).is_err());
    data["data"]["repository"]["viewerPermission"] = json!("ADMIN");
    data["data"]["repository"]["pullRequest"]["headRefOid"] = json!("d".repeat(40));
    reply(&dir, &data);
    assert!(rerun_failed(&reader, &pr).is_err());
    data["data"]["repository"]["pullRequest"]["headRefOid"] = json!(pr.head);
    data["data"]["repository"]["pullRequest"]["baseRefName"] = json!("release");
    reply(&dir, &data);
    assert!(rerun_failed(&reader, &pr).is_err());
    data["data"]["repository"]["pullRequest"]["baseRefName"] = json!("main");
    reply(&dir, &data);
    let writes = dir.path().join("writes");
    assert!(!writes.exists());
    rerun_failed(&reader, &pr).expect("approved rerun");
    assert_eq!(
        fs::read_to_string(writes).expect("GitHub request"),
        "repos/team/app/actions/jobs/123/rerun\n"
    );
}
