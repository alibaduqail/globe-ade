use super::*;
use globe_core::git::github::Checks;

fn item() -> Item {
    Item::parse(Kind::Pull, "https://github.com/org/repo/pull/42").unwrap()
}

fn status() -> WatchStatus {
    WatchStatus {
        number: 42,
        url: "https://github.com/Org/Repo/pull/42".into(),
        head: "f".repeat(40),
        stage: Stage::Open,
        checks: Checks::Running,
        mergeable: Some(true),
        merge_state: "CLEAN".into(),
        in_merge_queue: false,
        queue_state: None,
        feedback_id: None,
        review_decision: None,
    }
}

#[test]
fn links_distinguish_the_host_repository_number_and_kind_and_discard_tracking_data() {
    let expected = item();
    for url in [
        "https://github.com/Org/Repo/pull/42/files?foo=bar#diff",
        "https://github.com/org/repo/pull/42/",
    ] {
        let saved = Item::parse(Kind::Pull, url).unwrap();
        assert!(saved.same(&expected));
        assert!(!saved.url.contains("foo"));
    }
    for url in [
        "https://example.org/org/repo/pull/42",
        "https://github.com/org/fork/pull/42",
        "https://github.com/org/repo/pull/52",
    ] {
        let saved = Item::parse(Kind::Pull, url).unwrap();
        assert!(!saved.same(&expected));
        assert!(!saved.in_project("org/repo") || saved.number != 42);
    }
    assert!(Item::parse(Kind::Issue, "https://gitlab.com/group/sub/repo/-/issues/8").is_ok());
    assert!(
        Item::parse(
            Kind::Pull,
            "https://gitlab.com/group/sub/repo/-/merge_requests/8"
        )
        .is_ok()
    );
    for url in [
        "https://u:secret@github.com/org/repo/pull/42",
        "https://github.com/org/repo/issues/42",
        "https://github.com/org/repo/pull/0",
        "https://github.com/org/repo/pull/42more",
        "https://github.com/org/%2Frepo/pull/42",
        "https://github.com/org/repo/pull/42/other",
        "file:///org/repo/pull/42",
        "javascript:alert(1)",
    ] {
        assert!(Item::parse(Kind::Pull, url).is_err(), "{url}");
    }
}

#[test]
fn work_items_keep_their_service_scope_and_number() {
    for (address, url, scope, number) in [
        (
            "https://linear.app/acme/issue/eng-12/fix-the-search?x=1#comment",
            "https://linear.app/acme/issue/ENG-12",
            "acme/ENG",
            12,
        ),
        (
            "https://acme.atlassian.net/browse/OPS-7?focusedCommentId=3",
            "https://acme.atlassian.net/browse/OPS-7",
            "acme.atlassian.net/OPS",
            7,
        ),
        (
            "https://dev.azure.com/acme/Web%20App/_workitems/edit/44/",
            "https://dev.azure.com/acme/Web%20App/_workitems/edit/44",
            "acme/Web App",
            44,
        ),
    ] {
        let item = Item::parse(Kind::Issue, address).unwrap();
        assert_eq!(
            (item.url.as_str(), item.repository.as_str(), item.number),
            (url, scope, number)
        );
        // A saved link is read again before it is shown.
        assert!(Item::parse(Kind::Issue, &item.url).unwrap().same(&item));
        assert!(Item::parse(Kind::Pull, address).is_err());
    }
    for address in [
        "https://linear.app.evil.invalid/acme/issue/ENG-12",
        "https://atlassian.net.evil.invalid/browse/OPS-7",
        "https://acme.atlassian.net/browse/OPS-0",
        "https://acme.atlassian.net:8443/browse/OPS-7",
        "http://acme.atlassian.net/browse/OPS-7",
        "https://dev.azure.com/acme/%2e%2e/_workitems/edit/44",
        "https://linear.app/acme/project/ENG-12",
    ] {
        assert!(Item::parse(Kind::Issue, address).is_err(), "{address}");
    }
}

#[test]
fn a_watch_is_edge_triggered_and_terminal_events_stop_future_reads() {
    let mut item = item();
    item.start(false);
    let mut snapshot = status();
    assert_eq!(item.observed(Ok(snapshot.clone())), None);
    assert_eq!(item.observed(Ok(snapshot.clone())), None);
    snapshot.checks = Checks::Failed(vec!["CI".into()]);
    assert_eq!(
        item.observed(Ok(snapshot.clone())),
        Some(Signal::ChecksFailed)
    );
    assert_eq!(item.observed(Ok(snapshot.clone())), None);
    snapshot.checks = Checks::Passed;
    assert_eq!(
        item.observed(Ok(snapshot.clone())),
        Some(Signal::ChecksPassed)
    );
    snapshot.mergeable = Some(false);
    assert_eq!(item.observed(Ok(snapshot.clone())), Some(Signal::Conflict));
    snapshot.mergeable = Some(true);
    snapshot.in_merge_queue = true;
    assert_eq!(item.observed(Ok(snapshot.clone())), None);
    snapshot.in_merge_queue = false;
    assert_eq!(item.observed(Ok(snapshot.clone())), Some(Signal::LeftQueue));
    snapshot.feedback_id = Some("review-1".into());
    assert_eq!(item.observed(Ok(snapshot.clone())), Some(Signal::Feedback));
    assert_eq!(item.observed(Ok(snapshot.clone())), None);
    snapshot.stage = Stage::Merged;
    assert_eq!(item.observed(Ok(snapshot.clone())), Some(Signal::Merged));
    assert!(!item.watching());
    assert_eq!(item.observed(Ok(snapshot)), None);
}

#[test]
fn a_failed_read_never_links_a_different_repository_or_reenables_a_stopped_watch() {
    let mut entry = item();
    entry.start(true);
    let mut other = status();
    other.url = "https://github.com/another/repo/pull/42".into();
    for _ in 0..7 {
        assert_eq!(entry.observed(Ok(other.clone())), None);
        assert!(entry.watching());
    }
    assert_eq!(entry.observed(Err(())), Some(Signal::Unavailable));
    assert!(!entry.watching());
    assert!(entry.status.is_none());
    assert_eq!(entry.observed(Ok(status())), None);
    assert!(!entry.watching());
}

#[test]
fn feedback_only_loops_stop_and_a_roundtrip_preserves_the_budget() {
    let mut entry = item();
    entry.start(false);
    let mut pr = status();
    entry.observed(Ok(pr.clone()));
    for i in 1..=10 {
        pr.feedback_id = Some(format!("comment-{i}"));
        entry = serde_json::from_value(serde_json::to_value(&entry).unwrap()).unwrap();
        assert_eq!(entry.observed(Ok(pr.clone())), Some(Signal::Feedback));
        assert_eq!(entry.watching(), i < 10);
    }
}
