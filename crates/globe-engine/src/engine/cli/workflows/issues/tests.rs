#![allow(clippy::unwrap_used)]
use super::*;

const MINUTE: i64 = 60_000;
const NOW: i64 = 1_800_000_000_000;

fn watch(floor: i64) -> Watch {
    Watch::new(Timestamp::from_millisecond(floor).unwrap())
}

fn item(number: u64, opened_ms: i64) -> Found {
    Found::new(
        format!("https://github.com/acme/app/issues/{number}"),
        opened_ms,
        json!({ "number": number }),
    )
}

/// Start what the look found, as `Book::absorb` does, and name what started.
fn start(watch: &mut Watch, found: Vec<Found>, now: i64) -> Vec<u64> {
    let fresh = watch.fresh(found);
    let started = fresh
        .iter()
        .map(|found| found.payload["number"].as_u64().unwrap())
        .collect();
    for found in fresh {
        watch.mark(found.receipt, found.opened_ms, now);
    }
    started
}

#[test]
fn only_items_opened_after_the_floor_start_and_each_starts_once() {
    let mut w = watch(NOW);
    let listing = || {
        vec![
            item(1, NOW - 1),
            item(3, NOW + 5),
            item(2, NOW),
            item(3, NOW + 5),
        ]
    };
    assert_eq!(start(&mut w, listing(), NOW + MINUTE), [2, 3]);
    assert!(start(&mut w, listing(), NOW + 2 * MINUTE).is_empty());
}

#[test]
fn items_sharing_a_moment_and_late_search_results_each_start_once() {
    let mut w = watch(NOW);
    assert_eq!(
        start(&mut w, vec![item(5, NOW + MINUTE)], NOW + 2 * MINUTE),
        [5]
    );
    // Listed a look later, opened earlier or at the same moment.
    let late = vec![
        item(6, NOW + MINUTE),
        item(4, NOW + 30_000),
        item(5, NOW + MINUTE),
    ];
    assert_eq!(start(&mut w, late, NOW + 3 * MINUTE), [4, 6]);
    assert_eq!(
        start(&mut w, vec![item(9, NOW + 20 * MINUTE)], NOW + 21 * MINUTE),
        [9]
    );
    // Opened more than the late window before the newest start.
    let stale = vec![item(7, NOW + 2 * MINUTE), item(5, NOW + MINUTE)];
    assert!(start(&mut w, stale, NOW + 22 * MINUTE).is_empty());
}

#[test]
fn a_tracker_clock_ahead_of_this_one_hides_nothing_that_opens_later() {
    let year = 365 * 24 * 60 * MINUTE;
    let mut w = watch(NOW);
    assert_eq!(start(&mut w, vec![item(1, NOW + year)], NOW + MINUTE), [1]);
    assert_eq!(
        start(&mut w, vec![item(2, NOW + 2 * MINUTE)], NOW + 3 * MINUTE),
        [2]
    );
    assert!(start(&mut w, vec![item(1, NOW + year)], NOW + 4 * MINUTE).is_empty());
}

#[test]
fn receipts_stay_bounded_and_what_they_drop_stays_behind_the_floor() {
    let count = RECEIPTS as u64 + 44;
    let listing = || {
        (1..=count)
            .map(|n| item(n, NOW + n as i64))
            .collect::<Vec<_>>()
    };
    let mut w = watch(NOW);
    assert_eq!(start(&mut w, listing(), NOW + MINUTE).len(), count as usize);
    assert!(w.started.len() <= RECEIPTS);
    assert!(w.valid());
    assert!(start(&mut w, listing(), NOW + 2 * MINUTE).is_empty());
}

#[test]
fn a_saved_watch_keeps_its_receipts_and_reads_again_after_a_restart() {
    let mut w = watch(NOW);
    assert_eq!(start(&mut w, vec![item(2, NOW + 1)], NOW + MINUTE), [2]);
    w.looked_ms = Some(NOW + MINUTE);
    assert!(!w.due(NOW + MINUTE + 1));
    assert!(w.due(NOW + 2 * MINUTE));
    // A clock moved back reads again rather than waiting for it to catch up.
    assert!(w.due(NOW));
    let saved = serde_json::to_string(&w).unwrap();
    assert!(!saved.contains("looked"));
    let mut restored: Watch = serde_json::from_str(&saved).unwrap();
    assert!(restored.valid());
    assert!(restored.due(NOW + MINUTE + 1));
    assert!(start(&mut restored, vec![item(2, NOW + 1)], NOW + 3 * MINUTE).is_empty());
    for broken in [
        r#"{"floorMs":1,"started":{"short":1}}"#,
        r#"{"floorMs":1,"looked":2}"#,
        r#"{"floorMs":99999999999999999}"#,
    ] {
        assert!(!serde_json::from_str::<Watch>(broken).is_ok_and(|w| w.valid()));
    }
}

#[test]
fn a_restart_moves_the_floor_and_keeps_receipts_from_a_clock_ahead() {
    let mut w = watch(NOW);
    let ahead = item(1, NOW + 10 * MINUTE);
    assert_eq!(start(&mut w, vec![ahead], NOW + MINUTE), [1]);
    w.looked_ms = Some(NOW + MINUTE);
    w.restart(Timestamp::from_millisecond(NOW + 2 * MINUTE).unwrap());
    assert!(w.due(NOW + 2 * MINUTE));
    let listing = vec![
        item(1, NOW + 10 * MINUTE),
        item(2, NOW + MINUTE),
        item(3, NOW + 3 * MINUTE),
    ];
    assert_eq!(start(&mut w, listing, NOW + 3 * MINUTE), [3]);
}

#[test]
fn a_remote_renamed_to_other_capitals_names_the_same_items() {
    let mut w = watch(NOW);
    let at = |url: &str| Found::new(url.into(), NOW + 1, json!({ "number": 3 }));
    assert_eq!(
        start(
            &mut w,
            vec![at("https://github.com/Acme/App/issues/3")],
            NOW + MINUTE
        ),
        [3]
    );
    let listing = vec![
        at("https://github.com/acme/app/issues/3"),
        at("https://GitHub.com/ACME/app/issues/3"),
    ];
    assert!(start(&mut w, listing, NOW + 2 * MINUTE).is_empty());
    assert!(same_tracker("github.com/Acme/App", "github.com/acme/app"));
    assert!(!same_tracker("github.com/acme/app", "github.com/acme/api"));
}

#[test]
fn a_whole_second_counts_from_the_second_the_trigger_turned_on() {
    let on = Timestamp::from_millisecond(NOW + 500).unwrap();
    let w = Watch::new(on);
    let second = Timestamp::from_millisecond(NOW).unwrap();
    let whole = format!("{second}");
    assert!(!whole.contains('.'), "{whole}");
    let (written, latest) = moment(&whole).unwrap();
    assert_eq!((written, latest), (NOW, NOW + 999));
    assert!(w.is_fresh(&item(1, latest)));
    // A precise time says when it opened, so one from before the click stays out.
    let (_, precise) = moment(&format!(
        "{:.3}",
        Timestamp::from_millisecond(NOW + 100).unwrap()
    ))
    .unwrap();
    assert_eq!(precise, NOW + 100);
    assert!(!w.is_fresh(&item(2, precise)));
    assert!(moment("yesterday").is_none());
}

#[test]
fn crowded_receipts_say_that_the_floor_moved() {
    let mut w = watch(NOW);
    let crowded: Vec<bool> = (0..=RECEIPTS as u64)
        .map(|n| {
            let found = item(n, NOW + 1);
            w.mark(found.receipt, found.opened_ms, NOW + MINUTE)
        })
        .collect();
    assert!(crowded[..RECEIPTS].iter().all(|c| !c));
    assert!(crowded[RECEIPTS]);
    // Every receipt from that moment left, so none of them can start again.
    assert!(w.started.is_empty());
    assert!(start(&mut w, vec![item(7, NOW + 1)], NOW + 2 * MINUTE).is_empty());
    assert_eq!(
        start(&mut w, vec![item(900, NOW + 2)], NOW + 2 * MINUTE),
        [900]
    );
}

#[test]
fn a_read_stamped_ahead_of_the_clock_is_due_at_once() {
    let mut w = watch(NOW);
    assert_eq!(w.next_look(NOW), 0);
    w.looked_ms = Some(NOW);
    assert_eq!(w.next_look(NOW + 1), NOW + MINUTE);
    w.looked_ms = Some(NOW + 10 * MINUTE);
    assert_eq!(w.next_look(NOW), 0);
    assert!(w.due(NOW));
}

fn look(tracker: &str, found: Vec<Found>) -> Look {
    let mut look = Look::new(tracker.into());
    look.found = found;
    look
}

#[test]
fn a_resume_approves_only_the_tracker_its_pause_named() {
    let mut w = watch(NOW);
    w.approved = Some("github.com/acme/app".into());
    assert!(w.settled_by(&look("github.com/Acme/App", vec![])));
    assert!(!w.settled_by(&look("github.com/other/app", vec![])));
    assert!(!w.settled_by(&look("github.com/acme/app", vec![item(1, NOW + 1)])));
    w.moved = Some("github.com/other/app".into());
    w.passed.unread = true;
    w.restart(Timestamp::from_millisecond(NOW + MINUTE).unwrap());
    assert_eq!(w.approved.as_deref(), Some("github.com/other/app"));
    assert!(w.moved.is_none() && w.passed.is_empty());
    // A plain pause keeps the approval it had.
    w.restart(Timestamp::from_millisecond(NOW + 2 * MINUTE).unwrap());
    assert_eq!(w.approved.as_deref(), Some("github.com/other/app"));
}

#[test]
fn what_was_passed_over_stays_beside_a_later_problem_and_is_said_once() {
    let mut w = watch(NOW);
    assert_eq!(status(None, &w), None);
    w.passed.unread = true;
    w.passed.cut = true;
    for n in 1..=5 {
        w.passed.refuse(
            &format!("https://github.com/acme/app/issues/{n}"),
            "Too big.",
        );
    }
    assert_eq!(w.passed.refused.len(), REFUSED);
    assert!(w.passed.refused[0].contains("issues/3 started no run"));
    let shown = status(Some("GitHub took too long to respond."), &w).unwrap();
    assert!(shown.starts_with("GitHub took too long"), "{shown}");
    assert!(
        shown.contains("issues/5 started no run. Too big."),
        "{shown}"
    );
    assert!(shown.contains("could not read"), "{shown}");
    assert!(shown.contains("one look reads"), "{shown}");
    assert!(definition::label(&shown, 2048));
    // A secret in one line hides that line only.
    let leaked = status(Some("token: abc"), &w).unwrap();
    assert!(!leaked.contains("abc") && leaked.contains("could not read"));
    assert!(w.valid());
    // A look that was cut again changes nothing already said.
    w.approved = Some("github.com/acme/app".into());
    let mut cut = look("github.com/acme/app", vec![]);
    cut.cut = true;
    assert!(w.settled_by(&cut));
    w.passed.cut = false;
    assert!(!w.settled_by(&cut));
}

#[test]
fn a_saved_watch_refuses_unreadable_approvals_and_notes() {
    let mut w = watch(NOW);
    w.approved = Some("github.com/acme/app".into());
    w.passed
        .refuse("https://github.com/acme/app/issues/1", "Too big.");
    let saved = serde_json::to_string(&w).unwrap();
    let restored: Watch = serde_json::from_str(&saved).unwrap();
    assert!(restored.valid());
    assert_eq!(restored, w);
    for broken in [
        r#"{"floorMs":1,"approved":"line\nbreak"}"#,
        r#"{"floorMs":1,"moved":" "}"#,
        r#"{"floorMs":1,"passed":{"refused":["a","b","c","d"]}}"#,
        r#"{"floorMs":1,"passed":{"refused":[""]}}"#,
        r#"{"floorMs":1,"passed":{"other":true}}"#,
    ] {
        assert!(
            !serde_json::from_str::<Watch>(broken).is_ok_and(|w| w.valid()),
            "{broken}"
        );
    }
}
