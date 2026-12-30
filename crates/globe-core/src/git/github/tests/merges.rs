use super::super::{Action, Merge, MergePlan, Mutation};
use super::{TempDir, Value, fixture, fs, json, pull};

fn current() -> Value {
    let mut pr = pull();
    pr["headRefOid"] = json!("a".repeat(40));
    pr["baseRefOid"] = json!("c".repeat(40));
    pr["commits"]["nodes"][0]["commit"]["oid"] = pr["headRefOid"].clone();
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"] = json!("PENDING");
    pr["mergeStateStatus"] = json!("BLOCKED");
    pr["mergeable"] = json!("MERGEABLE");
    pr["viewerCanEnableAutoMerge"] = json!(true);
    pr["isInMergeQueue"] = json!(false);
    pr["autoMergeRequest"] = Value::Null;
    pr["isMergeQueueEnabled"] = json!(false);
    pr
}

fn stacked() -> Value {
    let mut selected = current();
    selected["mergeStateStatus"] = json!("CLEAN");
    selected["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = Value::Null;
    selected["repository"] = json!({"nameWithOwner":"team/app"});
    selected["baseRefName"] = json!("foundation");
    selected["viewerCanEnableStack"] = json!(true);
    let mut bottom = selected.clone();
    bottom["id"] = json!("PR_below");
    bottom["number"] = json!(17);
    bottom["title"] = json!("Prepare the schema");
    bottom["headRefName"] = json!("foundation");
    bottom["baseRefName"] = json!("main");
    bottom["headRefOid"] = selected["baseRefOid"].clone();
    bottom["baseRefOid"] = json!("d".repeat(40));
    let mut above = selected.clone();
    above["id"] = json!("PR_above");
    above["number"] = json!(21);
    above["title"] = json!("Follow-up");
    above["headRefName"] = json!("later");
    above["baseRefName"] = json!("globe/task");
    above["headRefOid"] = json!("f".repeat(40));
    above["baseRefOid"] = selected["headRefOid"].clone();
    selected["stack"] = json!({"id":"ST_9","number":9,"size":3,"baseRefName":"main",
    "entries":{"pageInfo":{"hasNextPage":false},"nodes":[
        {"position":1,"pullRequest":bottom},
        {"position":2,"pullRequest":selected},
        {"position":3,"pullRequest":above}
    ]}});
    selected
}

#[test]
fn joining_a_stack_rechecks_every_base_before_creating_or_appending_layers() {
    let (dir, target, gh) = fixture();
    let reader = gh.reader(&(&target).into(), None).unwrap();
    let mut selected = stacked();
    let mut parent = selected["stack"]["entries"]["nodes"][0]["pullRequest"].clone();
    let stack = selected["stack"].take();
    respond(&dir, &selected);
    let snapshot = reader.snapshot(19).unwrap();
    let base = |pr: &Value| {
        fs::write(dir.path().join("base"),json!({"data":{"viewer":{"login":"reviewer"},"repository":{
            "nameWithOwner":"Team/App","viewerPermission":"WRITE","defaultBranchRef":{"name":"main"},
            "pullRequests":{"pageInfo":{"hasNextPage":false},"nodes":[pr]}
        }}}).to_string()).unwrap();
    };
    base(&parent);
    let plan = reader.stack_join(&snapshot, "foundation").unwrap();
    assert!(plan.description().contains("#17"));
    assert!(reader.join_stack(&plan, 19, || false).is_err());
    let mut moved = parent.clone();
    moved["headRefOid"] = json!("e".repeat(40));
    base(&moved);
    assert!(reader.join_stack(&plan, 19, || true).is_err());
    let mut malformed = parent.clone();
    malformed["baseRefOid"] = json!("unverified");
    base(&malformed);
    assert!(reader.stack_join(&snapshot, "foundation").is_err());
    parent["stack"] = stack;
    base(&parent);
    assert!(reader.stack_join(&snapshot, "foundation").is_err());
    assert!(!dir.path().join("writes").exists());
    let result = json!({"number":9,"base":{"ref":"main"},"pull_requests":[
        {"number":17,"head":{"ref":"foundation","sha":"c".repeat(40)}},
        {"number":19,"head":{"ref":"globe/task","sha":"a".repeat(40)}}]});
    fs::write(dir.path().join("result"), result.to_string()).unwrap();
    let mut original = parent.clone();
    original["stack"] = Value::Null;
    base(&original);
    let joined = reader.join_stack(&plan, 19, || true).unwrap();
    assert_eq!(joined.number, 9);
    assert_eq!(joined.numbers, [17, 19]);
    assert_eq!(joined.url, "https://github.com/team/app/stack/9");
    let path = dir.path().join("writes");
    let args = fs::read_to_string(&path).unwrap();
    assert!(args.contains("pull_requests[]=17\0-F\0pull_requests[]=19"));
    parent["stack"]["size"] = json!(1);
    parent["stack"]["entries"]["nodes"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    base(&parent);
    let append = reader.stack_join(&snapshot, "foundation").unwrap();
    let mutation = Mutation::Join(Box::new(append));
    let mut checks = 0;
    assert!(
        reader
            .pull(Some(19), true)
            .unwrap()
            .send(
                reader
                    .pull(Some(19), true)
                    .unwrap()
                    .approval(mutation.clone())
                    .unwrap(),
                || {
                    checks += 1;
                    checks < 3
                }
            )
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), args);
    reader.update(&snapshot, mutation, false).unwrap();
    let calls = fs::read_to_string(path).unwrap();
    let last = &calls[args.len()..];
    assert!(
        last.contains("stacks/9/add")
            && last.contains("pull_requests[]=19")
            && !last.contains("pull_requests[]=17")
    );
}

#[test]
fn auto_merge_of_a_stack_needs_stack_permission_and_is_cancelled_on_its_parent_request() {
    let (dir, target, gh) = fixture();
    let reader = gh.reader(&(&target).into(), None).unwrap();
    let mut pr = stacked();
    pr["stack"]["entries"]["nodes"][0]["pullRequest"]["mergeStateStatus"] = json!("BLOCKED");
    respond(&dir, &pr);
    let first = reader.pull(Some(19), true).unwrap();
    let plan = MergePlan::AutoStack(Merge::Squash);
    let status = first.detail().unwrap().access.merge;
    assert_eq!(status.plans, [plan]);
    assert_eq!(status.requested(None, true, true), Some(plan));
    assert_eq!(status.requested(None, true, false), None);
    assert_eq!(status.requested(None, false, true), None);
    assert_eq!(status.requested(Some(Merge::Rebase), true, true), None);
    let propose = || {
        first
            .approval(Mutation::Change(Action::Merge(plan)))
            .unwrap()
    };
    let mut no = pr.clone();
    no["viewerCanEnableStack"] = json!(false);
    respond(&dir, &no);
    assert!(
        reader
            .pull(Some(19), true)
            .unwrap()
            .send(propose(), || true)
            .is_err()
    );
    assert!(!dir.path().join("writes").exists());
    let auto = json!({"mergeMethod":"SQUASH","enabledBy":{"login":"reviewer"},"enabledAt":"2026-12-26T11:01:00Z","pullRequest":{"number":19}});
    fs::write(
        dir.path().join("result"),
        json!({"data":{"enablePullRequestAutoMerge":{"pullRequest":{
            "id":"PR_test","headRefOid":pr["headRefOid"],"autoMergeRequest":auto
        }}}})
        .to_string(),
    )
    .unwrap();
    respond(&dir, &pr);
    reader
        .pull(Some(19), true)
        .unwrap()
        .send(propose(), || true)
        .unwrap();
    pr["stackAuto"] = auto;
    pr["viewerCanDisableStack"] = json!(true);
    respond(&dir, &pr);
    let armed = reader.pull(Some(19), true).unwrap();
    let cancel = || {
        armed
            .approval(Mutation::Change(Action::Merge(MergePlan::CancelStack)))
            .unwrap()
    };
    let mut changed = pr.clone();
    changed["stackAuto"]["pullRequest"]["number"] = json!(21);
    respond(&dir, &changed);
    assert!(
        reader
            .pull(Some(19), true)
            .unwrap()
            .send(cancel(), || true)
            .is_err()
    );
    fs::write(
        dir.path().join("result"),
        json!({"data":{"disablePullRequestAutoMerge":{"pullRequest":{
            "id":"PR_test","headRefOid":pr["headRefOid"],"autoMergeRequest":null
        }}}})
        .to_string(),
    )
    .unwrap();
    armed.send(cancel(), || true).unwrap();
    let args = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert_eq!(args.matches("includeStack:true").count(), 4);
    assert_eq!(args.matches("expectedHeadOid:$head").count(), 1);
}

#[test]
fn a_stack_merge_reviews_only_the_lower_layers_and_stops_if_any_head_moves() {
    let (dir, target, gh) = fixture();
    let reader = gh.reader(&(&target).into(), None).unwrap();
    let selected = stacked();
    respond(&dir, &selected);
    let first = reader.pull(Some(19), true).unwrap();
    let pull = first.detail().unwrap();
    let stack = pull.access.merge.stack.as_ref().unwrap();
    assert_eq!(stack.position, 2);
    assert_eq!(stack.layers.len(), 3);
    let plan = MergePlan::Stack(Merge::Squash);
    assert_eq!(pull.access.merge.plans, [plan]);
    let details = plan.details(&pull);
    assert!(details.contains("#17") && details.contains("#19") && !details.contains("#21"));
    assert!(details.contains(&"c".repeat(40)) && details.contains(&"a".repeat(40)));
    let approved = || {
        first
            .approval(Mutation::Change(Action::Merge(plan)))
            .unwrap()
    };
    for path in [
        "/stack/entries/nodes/0/pullRequest/headRefOid",
        "/stack/entries/nodes/0/pullRequest/baseRefOid",
        "/stack/id",
    ] {
        let mut changed = selected.clone();
        *changed.pointer_mut(path).unwrap() = json!("e".repeat(40));
        respond(&dir, &changed);
        assert!(
            reader
                .pull(Some(19), true)
                .unwrap()
                .send(approved(), || true)
                .is_err()
        );
    }
    assert!(!dir.path().join("writes").exists());
    respond(&dir, &selected);
    fs::write(
        dir.path().join("result"),
        r#"{"status":"pending","details":{"uuid":"pending-21"}}"#,
    )
    .unwrap();
    reader
        .pull(Some(19), true)
        .unwrap()
        .send(approved(), || true)
        .unwrap();
    let args = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert_eq!(args.matches("merge-async").count(), 1);
    assert!(
        args.contains("merge_action=default")
            && args.contains("merge_method=squash")
            && args.contains(&format!("sha={}", "a".repeat(40)))
    );
    assert!(!args.contains("mergePullRequest"));
}

#[test]
fn an_incomplete_or_nonlocal_stack_is_never_treated_as_a_single_merge() {
    let (dir, target, gh) = fixture();
    let reader = gh.reader(&(&target).into(), None).unwrap();
    for (path, value) in [
        ("/stack/entries/pageInfo/hasNextPage", json!(true)),
        (
            "/stack/entries/nodes/0/pullRequest/repository/nameWithOwner",
            json!("other/repo"),
        ),
        ("/stack/entries/nodes/0/pullRequest/headRefOid", Value::Null),
        ("/stack/entries/nodes/0/pullRequest/isDraft", json!(true)),
        ("/stack/entries/nodes/0/position", json!(2)),
        (
            "/stack/entries/nodes/1/pullRequest/headRefOid",
            json!("0".repeat(40)),
        ),
    ] {
        let mut changed = stacked();
        *changed.pointer_mut(path).unwrap() = value;
        respond(&dir, &changed);
        let now = reader.pull(Some(19), true).unwrap();
        assert!(
            now.detail().unwrap().access.merge.plans.is_empty(),
            "{path}"
        );
    }
    assert!(!dir.path().join("writes").exists());
}

#[test]
fn joining_and_leaving_a_queue_never_substitutes_a_direct_merge_or_a_new_entry() {
    let (dir, target, gh) = fixture();
    let reader = gh.reader(&(&target).into(), None).unwrap();
    let mut pr = current();
    pr["isMergeQueueEnabled"] = json!(true);
    pr["mergeStateStatus"] = json!("CLEAN");
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = Value::Null;
    respond(&dir, &pr);
    let initial = reader.pull(Some(19), true).unwrap();
    assert_eq!(
        initial.detail().unwrap().access.merge.plans,
        [MergePlan::Queue]
    );
    let enter = initial
        .approval(Mutation::Change(Action::Merge(MergePlan::Queue)))
        .unwrap();
    pr["isInMergeQueue"] = json!(true);
    pr["mergeQueueEntry"] = json!({"id":"EQ_1","state":"QUEUED","position":2});
    let mut queued_layer = stacked();
    queued_layer["isInMergeQueue"] = json!(true);
    queued_layer["mergeQueueEntry"] = pr["mergeQueueEntry"].clone();
    queued_layer["stack"]["entries"]["nodes"][1]["pullRequest"]["isInMergeQueue"] = json!(true);
    respond(&dir, &queued_layer);
    let stacked = reader.pull(Some(19), true).unwrap().detail().unwrap();
    assert_eq!(stacked.access.merge.plans, [MergePlan::Dequeue]);
    respond(&dir, &pr);
    fs::write(
        dir.path().join("result"),
        json!({"data":{"enqueuePullRequest":{"mergeQueueEntry":{"id":"EQ_1","pullRequest":pr}}}})
            .to_string(),
    )
    .unwrap();
    initial.send(enter, || true).unwrap();
    respond(&dir, &pr);
    let queued = reader.pull(Some(19), true).unwrap();
    assert!(
        queued
            .detail()
            .unwrap()
            .access
            .merge
            .summary()
            .unwrap()
            .contains("position 2")
    );
    let leave = || {
        queued
            .approval(Mutation::Change(Action::Merge(MergePlan::Dequeue)))
            .unwrap()
    };
    pr["mergeQueueEntry"]["id"] = json!("EQ_2");
    respond(&dir, &pr);
    assert!(
        reader
            .pull(Some(19), true)
            .unwrap()
            .send(leave(), || true)
            .is_err()
    );
    pr["isInMergeQueue"] = json!(false);
    fs::write(
        dir.path().join("result"),
        json!({"data":{"dequeuePullRequest":{"mergeQueueEntry":{"id":"EQ_1","pullRequest":pr}}}})
            .to_string(),
    )
    .unwrap();
    queued.send(leave(), || true).unwrap();
    let args = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert!(
        args.contains("enqueuePullRequest")
            && args.contains("expectedHeadOid:$head")
            && args.contains("dequeuePullRequest")
    );
    assert!(!args.contains("method="));
}

fn respond(dir: &TempDir, pr: &Value) {
    fs::write(
        dir.path().join("response"),
        json!({"data":{"viewer":{"login":"reviewer"},"repository":{
            "nameWithOwner":"Team/App","viewerPermission":"WRITE","autoMergeAllowed":true,
            "squashMergeAllowed":true,"pullRequest":pr
        }}})
        .to_string(),
    )
    .unwrap();
}

#[test]
fn auto_merge_requires_exact_consent_and_the_same_head_permission_and_queue() {
    let (dir, target, gh) = fixture();
    let reader = gh.reader(&(&target).into(), None).unwrap();
    let mut pr = current();
    respond(&dir, &pr);
    let inspection = reader.pull(Some(19), true).unwrap();
    let action = MergePlan::Auto(Merge::Squash);
    let propose = || {
        inspection
            .approval(Mutation::Change(Action::Merge(action)))
            .unwrap()
    };
    assert!(
        inspection
            .approval(Mutation::Change(Action::Merge(MergePlan::Now(
                Merge::Squash
            ))))
            .is_err()
    );
    assert!(inspection.send(propose(), || false).is_err());
    for (key, value) in [
        ("viewerCanEnableAutoMerge", json!(false)),
        ("isInMergeQueue", json!(true)),
        ("isMergeQueueEnabled", json!(true)),
        ("isDraft", json!(true)),
        ("mergeable", json!("CONFLICTING")),
        ("baseRefOid", json!("d".repeat(40))),
    ] {
        let mut stale = pr.clone();
        stale[key] = value;
        respond(&dir, &stale);
        assert!(
            reader
                .pull(Some(19), true)
                .unwrap()
                .send(propose(), || true)
                .is_err(),
            "{key}"
        );
    }
    assert!(!dir.path().join("writes").exists());
    pr["viewerCanDisableAutoMerge"] = json!(true);
    pr["autoMergeRequest"] = json!({"enabledAt":"2026-12-01T01:00:00Z","enabledBy":{"login":"alex"},"mergeMethod":"SQUASH","pullRequest":{"number":19}});
    pr["viewerCanEnableAutoMerge"] = json!(false);
    fs::write(
        dir.path().join("result"),
        json!({"data":{"enablePullRequestAutoMerge":{"pullRequest":pr}}}).to_string(),
    )
    .unwrap();
    inspection.send(propose(), || true).unwrap();
    let args = fs::read_to_string(dir.path().join("writes")).unwrap();
    assert!(
        args.contains("expectedHeadOid:$head")
            && args.contains("method=SQUASH")
            && args.contains(&format!("head={}", "a".repeat(40)))
    );
    respond(&dir, &pr);
    let armed = reader.pull(Some(19), true).unwrap();
    let cancel = || {
        armed
            .approval(Mutation::Change(Action::Merge(MergePlan::Cancel)))
            .unwrap()
    };
    pr["autoMergeRequest"]["enabledAt"] = json!("2026-12-03T01:00:00Z");
    respond(&dir, &pr);
    assert!(
        reader
            .pull(Some(19), true)
            .unwrap()
            .send(cancel(), || true)
            .is_err()
    );
    fs::write(
        dir.path().join("result"),
        json!({"data":{"disablePullRequestAutoMerge":{"pullRequest":current()}}}).to_string(),
    )
    .unwrap();
    armed.send(cancel(), || true).unwrap();
    assert!(
        fs::read_to_string(dir.path().join("writes"))
            .unwrap()
            .contains("disablePullRequestAutoMerge")
    );
}
