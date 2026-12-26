use super::{Report, State, folder, top};
use crate::{
    accounts::Provider,
    shell::{
        settings::Panel,
        status,
        tests::{click, setup},
    },
    usage::tests::hear,
};
use globe_core::{
    runtime::Update,
    session::{Command, Event, Outcome, SessionId},
    usage::Tokens,
};
use globe_engine::usage::Entry;
use gpui::{TestAppContext, VisualTestContext};
use jiff::{Timestamp, civil::date, tz::TimeZone};
use std::path::PathBuf;

fn entry(at: &str, provider: Provider, model: &str, project: &str, output: u64) -> Entry {
    let at = at.parse::<Timestamp>().unwrap();
    Entry {
        at_ms: at.as_millisecond() as u64,
        project: project.into(),
        thread: "t".into(),
        provider,
        model: model.into(),
        tokens: Tokens {
            input: 1,
            output,
            cache_read: 1000,
            cache_write: 2,
        },
    }
}

#[test]
fn a_report_has_every_day_and_ranks_what_was_used() {
    use Provider::{Claude, Codex};
    let entries = [
        entry("2026-12-18T12:00:00Z", Claude, "opus", "/bakery", 900),
        // Still the evening before, eight hours further west.
        entry("2026-12-20T07:00:00Z", Claude, "opus", "/bakery", 7),
        entry("2026-12-25T12:00:00Z", Claude, "haiku", "/notes", 17),
        entry("2026-12-25T13:00:00Z", Codex, "astra", "/notes", 97),
        entry("2026-12-25T14:00:00Z", Claude, "opus", "/bakery", 7),
    ];
    let now = "2026-12-25T20:00:00Z".parse().unwrap();
    let west = TimeZone::fixed(jiff::tz::offset(-8));
    let report = Report::new(&entries, 7, now, &west);

    let days: Vec<_> = report.days.iter().map(|day| (day.date, day.used)).collect();
    assert_eq!(days.len(), 7);
    assert_eq!(days[0], (date(2026, 12, 19), [10, 0]));
    assert_eq!(days[1], (date(2026, 12, 20), [0, 0]));
    assert_eq!(days[6], (date(2026, 12, 25), [30, 100]));
    // The cache has a figure of its own, and is in none of the others.
    assert_eq!((report.total.output, report.total.cache_read), (128, 4000));
    let models: Vec<_> = report.models.iter().map(|((_, m), n)| (&**m, *n)).collect();
    assert_eq!(models, [("astra", 100), ("haiku", 20), ("opus", 20)]);
    let projects = report
        .projects
        .iter()
        .map(|(p, n)| (p.to_str().unwrap(), *n));
    assert_eq!(
        projects.collect::<Vec<_>>(),
        [("/notes", 120), ("/bakery", 20)]
    );
    let more = Report::new(&entries, 30, now, &west);
    assert_eq!(more.projects[0].1, 923);
}

#[test]
fn two_projects_with_one_name_are_told_apart() {
    let all = ["/work/site", "/home/site", "/work/notes"].map(|path| (PathBuf::from(path), 1));
    let names = all.each_ref().map(|(path, _)| folder(path, &all));
    assert_eq!(names, ["work/site", "home/site", "notes"]);
}

#[test]
fn a_chart_ends_at_a_round_number_that_holds_every_day() {
    for (highest, end) in [
        (0, 2),
        (3, 4),
        (10, 10),
        (11, 20),
        (430_000, 600_000),
        (950, 1000),
    ] {
        assert_eq!(top(highest), end, "{highest}");
    }
    assert_eq!(top(u64::MAX), u64::MAX);
}

#[gpui::test]
fn the_page_reads_the_counts_and_shows_any_of_its_ranges(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    click(cx, "settings");
    cx.run_until_parked();
    click(cx, "usage-settings");
    cx.run_until_parked();
    // Nothing is counted yet, which is no error.
    let read = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, cx| match &shell.usage.read(cx).state {
            State::Read { reports, .. } => reports.iter().map(|r| r.models.len()).collect(),
            _ => Vec::new(),
        })
    };
    assert_eq!(read(cx), [0, 0, 0]);
    assert!(cx.debug_bounds("usage-day-0").is_none());

    let now = Timestamp::now();
    let long_ago = now - jiff::SignedDuration::from_hours(24 * 20);
    let entries = [now, long_ago].map(|at| {
        entry(
            &at.to_string(),
            Provider::Claude,
            "claude-opus-5-6",
            "/bakery",
            40,
        )
    });
    let reports = super::RANGES.map(|days| Report::new(&entries, days, now, &TimeZone::UTC));
    cx.update(|_, cx| {
        let view = shell.read(cx).usage.clone();
        view.update(cx, |view, cx| {
            view.state = State::Read {
                reports: Box::new(reports),
                never: false,
                unreadable: 1,
            };
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("usage-day-29").is_some());
    click(cx, "usage-days-0");
    cx.run_until_parked();
    assert!(cx.debug_bounds("usage-day-6").is_some());
    assert!(cx.debug_bounds("usage-day-7").is_none());
}

#[gpui::test]
fn a_thread_says_how_full_it_is_and_which_limit_is_near(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chat = shell.read_with(cx, |shell, _| shell.spaces[0].threads[0].clone());
    let feed = |cx: &mut VisualTestContext, events: Vec<Event>| {
        cx.update(|window, cx| {
            let updates = events.into_iter().map(Update::Event);
            chat.update(cx, |chat, cx| chat.receive(updates, window, cx));
        });
        cx.run_until_parked();
    };
    let fill = |used, window| Event::ContextUsed {
        model: "claude-opus-5-6".into(),
        used,
        window,
    };
    let start = Event::TurnStarted {
        session: SessionId::new("s"),
        model: "claude-opus-5-6".into(),
        cwd: "/".into(),
    };
    feed(
        cx,
        vec![
            Event::Sent(Command::Prompt("Go".into())),
            start,
            fill(9, None),
        ],
    );
    assert!(cx.debug_bounds("context").is_none(), "its size is unknown");
    feed(cx, vec![fill(68_000, Some(200_000))]);
    assert!(cx.debug_bounds("context").is_some());
    // The next session of the provider starts empty, and another model has another size.
    let again = Event::TurnStarted {
        session: SessionId::new("another"),
        model: "claude-opus-5-6".into(),
        cwd: "/".into(),
    };
    let prompt = Event::Sent(Command::Prompt("Again".into()));
    let finished = Event::TurnFinished {
        outcome: Outcome::Completed,
    };
    feed(cx, vec![finished, prompt, again]);
    assert!(cx.debug_bounds("context").is_none());
    let other = Event::ContextUsed {
        model: "claude-haiku-5-5".into(),
        used: 9,
        window: Some(10),
    };
    feed(cx, vec![other]);
    assert!(cx.debug_bounds("context").is_none());

    cx.update(|_, cx| hear(74, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("plan-limit").is_none(), "plenty is left");
    cx.update(|_, cx| hear(82, cx));
    cx.run_until_parked();
    click(cx, "plan-limit");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.panel == Some(Panel::Usage)));
}

/// All agents share the plan, so they stop together.
#[gpui::test]
fn threads_that_a_limit_stopped_go_on_with_one_click(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let stop = |cx: &mut VisualTestContext, why: &str| {
        let chat = shell.read_with(cx, |shell, _| shell.spaces[0].threads[0].clone());
        cx.update(|window, cx| {
            let events = [
                Event::Sent(Command::Prompt("Go".into())),
                Event::TurnFinished {
                    outcome: Outcome::Failed {
                        errors: vec![why.into()],
                    },
                },
            ];
            let updates = events.into_iter().map(Update::Event);
            chat.update(cx, |chat, cx| chat.receive(updates, window, cx));
        });
        cx.run_until_parked();
        chat
    };
    cx.update(|_, cx| hear(100, cx));
    let first = stop(cx, "You've hit your weekly limit");
    assert!(
        cx.debug_bounds("limit-note").is_none(),
        "one has its own button"
    );
    click(cx, "new-thread");
    let other = stop(cx, "The network is down");
    assert!(
        cx.debug_bounds("limit-note").is_none(),
        "no limit stopped it"
    );
    click(cx, "new-thread");
    let second = stop(cx, "Usage limit reached");
    click(cx, "continue-all");
    cx.run_until_parked();
    assert!(cx.debug_bounds("limit-note").is_none());
    let waits = [first, other, second]
        .map(|chat| chat.read_with(cx, |chat, _| chat.summary().goes_on_ms.is_some()));
    assert_eq!(waits, [true, false, true]);
}

#[gpui::test]
fn a_thread_that_a_limit_stopped_offers_to_go_on_when_it_starts_again(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let chat = shell.read_with(cx, |shell, _| shell.spaces[0].threads[0].clone());
    cx.update(|window, cx| {
        let events = [
            Event::Sent(Command::Prompt("Go".into())),
            Event::TurnFinished {
                outcome: Outcome::Failed {
                    errors: vec!["You've hit your weekly limit".into()],
                },
            },
        ];
        let updates = events.into_iter().map(Update::Event);
        chat.update(cx, |chat, cx| chat.receive(updates, window, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("try-again").is_some());
    assert!(
        cx.debug_bounds("go-on-later").is_none(),
        "no limit is reached"
    );
    cx.update(|_, cx| hear(100, cx));
    cx.run_until_parked();
    click(cx, "go-on-later");
    cx.run_until_parked();
    // The message waits in the queue now, so nothing else offers it.
    assert!(cx.debug_bounds("again-bar").is_none());
    assert!(cx.debug_bounds("queue-bar").is_some());
    let line = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| status::line(&chat.read(cx).summary(), None, 0, cx))
    };
    // A minute after the start of 2100, which is still 2099 further west.
    let says = line(cx);
    let days = ["Continues on January 1", "Continues on December 31"];
    assert!(days.contains(&&*says), "{says}");
    click(cx, "queue-stay");
    cx.run_until_parked();
    assert_eq!(line(cx), "You've hit your weekly limit");
    assert!(cx.debug_bounds("queue-stay").is_none());
    assert!(cx.debug_bounds("go-on-later").is_some());
}
