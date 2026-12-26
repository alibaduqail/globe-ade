use super::{Range, Report, State, days, folder, hours, percent, top, weight};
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
use jiff::{Timestamp, tz::TimeZone};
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
    let report = Report::new(&entries, days(7, now, &west));

    let shown: Vec<_> = report.parts.iter().map(|p| (&*p.short, p.used)).collect();
    assert_eq!(shown.len(), 7);
    assert_eq!(shown[0], ("December 19", [10, 0]));
    assert_eq!(shown[1], ("December 20", [0, 0]));
    assert_eq!(shown[6], ("December 25", [30, 100]));
    assert_eq!(report.parts[6].name, "Friday, December 25");
    // What came from the cache is in the figure for that, and not in the chart.
    let total = report.total.tokens;
    assert_eq!((total.output, total.cache_read), (128, 4000));
    // Opus wrote less than Haiku, but it read the conversation twice.
    let models = report.models.iter().map(|((_, model), _)| &**model);
    assert_eq!(models.collect::<Vec<_>>(), ["astra", "opus", "haiku"]);
    let projects = report
        .projects
        .iter()
        .map(|(p, sum)| (p.to_str().unwrap(), sum));
    let projects: Vec<_> = projects.map(|(p, sum)| (p, sum.tokens.output)).collect();
    assert_eq!(projects, [("/notes", 114), ("/bakery", 14)]);
    let more = Report::new(&entries, days(30, now, &west));
    assert_eq!(more.projects[0].1.tokens.output, 914);
}

/// The limit began at 3:30 PM, and everything before that was for the last one.
#[test]
fn a_limit_of_five_hours_has_what_was_used_since_it_began() {
    use Provider::{Claude, Codex};
    let mut entries = [
        entry("2026-12-25T15:29:59Z", Claude, "opus", "/bakery", 900),
        entry("2026-12-25T15:30:00Z", Claude, "opus", "/bakery", 7),
        entry("2026-12-25T17:29:00Z", Claude, "opus", "/notes", 17),
        entry("2026-12-25T17:31:00Z", Codex, "astra", "/notes", 27),
    ];
    entries[2].thread = "other".into();
    let resets = "2026-12-25T20:30:00Z".parse().unwrap();
    let report = Report::new(&entries, hours(resets, &TimeZone::UTC));
    let used: Vec<_> = report.parts.iter().map(|part| part.used).collect();
    assert_eq!(used, [[10, 0], [20, 0], [0, 30], [0, 0], [0, 0]]);
    assert_eq!(report.parts[1].name, "4:30 PM to 5:30 PM");
    let threads = report
        .threads
        .iter()
        .map(|((_, id), sum)| (&**id, sum.tokens.output));
    assert_eq!(
        threads.collect::<Vec<_>>(),
        [("t", 27), ("other", 17), ("t", 7)]
    );
}

/// A long thread reads its whole conversation again with each step.
#[test]
fn a_share_counts_what_a_token_costs_and_not_only_how_many_there_are() {
    let tokens = |input, output, cache_read, cache_write| Tokens {
        input,
        output,
        cache_read,
        cache_write,
    };
    let one = weight(&tokens(1000, 0, 0, 0));
    assert_eq!(weight(&tokens(0, 200, 0, 0)), one);
    assert_eq!(weight(&tokens(0, 0, 10_000, 0)), one);
    assert!(weight(&tokens(0, 0, 0, 1000)) > one);
    assert_eq!(weight(&tokens(u64::MAX, 1, 1, 1)), u64::MAX);
    assert_eq!([0.424, 0.004, 1.].map(percent), ["42%", "< 1%", "100%"]);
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
            State::Read { reports, .. } => {
                let models = reports.iter().map(|(_, report)| report.models.len());
                models.collect()
            }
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
    let reports = super::DAYS.map(|count| {
        let range = Range::Days(count);
        (
            range,
            Report::new(&entries, range.parts(now, &TimeZone::UTC)),
        )
    });
    cx.update(|_, cx| {
        let view = shell.read(cx).usage.clone();
        view.update(cx, |view, cx| {
            view.state = State::Read {
                reports: reports.into(),
                never: false,
                unreadable: 1,
            };
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("usage-day-29").is_some());
    click(cx, "usage-range-0");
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
