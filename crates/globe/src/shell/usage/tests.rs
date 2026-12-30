use super::{ROWS, Range, Report, State, days, folder, hours, percent, threads, top, weight};
use crate::{
    accounts::Provider,
    shell::{
        settings::Panel,
        status,
        tests::{click, setup},
    },
    usage::{
        listed,
        tests::{hear, hear_five_hours},
    },
};
use globe_core::{
    runtime::Update,
    session::{Command, Event, Outcome, SessionId},
    usage::{Limits, Tokens},
};
use globe_engine::usage::{Backend, Entry};
use gpui::{KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};
use jiff::{Timestamp, tz::TimeZone};
use std::{path::PathBuf, time::Duration};

fn entry(at: &str, provider: Provider, model: &str, project: &str, output: u64) -> Entry {
    let at = at.parse::<Timestamp>().unwrap();
    Entry {
        at_ms: at.as_millisecond() as u64,
        project: project.into(),
        thread: "t".into(),
        provider,
        backend: Backend::Unknown,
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
    let report = Report::new(&entries, days(7, now, &west), None);

    let shown: Vec<_> = report.parts.iter().map(|p| (&*p.short, p.used)).collect();
    assert_eq!(shown.len(), 7);
    assert_eq!(shown[0], ("December 19", [10, 0, 0]));
    assert_eq!(shown[1], ("December 20", [0, 0, 0]));
    assert_eq!(shown[6], ("December 25", [30, 100, 0]));
    assert_eq!(report.parts[6].name, "Friday, December 25");
    // What came from the cache is in the figure for that, and not in the chart.
    let total = report.total.tokens;
    assert_eq!((total.output, total.cache_read), (128, 4000));
    // Opus wrote less than Haiku, but it read the conversation twice.
    let models = report.models.iter().map(|(model, _)| model.id.as_str());
    assert_eq!(models.collect::<Vec<_>>(), ["astra", "opus", "haiku"]);
    let projects = report
        .projects
        .iter()
        .map(|(p, sum)| (p.to_str().unwrap(), sum));
    let projects: Vec<_> = projects.map(|(p, sum)| (p, sum.tokens.output)).collect();
    assert_eq!(projects, [("/notes", 114), ("/bakery", 14)]);
    let more = Report::new(&entries, days(30, now, &west), None);
    assert_eq!(more.projects[0].1.tokens.output, 914);

    let local = entry("2026-12-25T16:00:00Z", Provider::Acp, "local", "/notes", 27);
    let combined = Report::new(&[entries[3].clone(), local], days(7, now, &west), None);
    assert_eq!(combined.parts[6].used, [0, 100, 30]);
    assert_eq!(combined.total.tokens.output, 124);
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
    // What another provider was asked meanwhile is no part of it.
    let parts = hours(resets, &TimeZone::UTC);
    let report = Report::new(&entries, parts, Some(Claude));
    let used: Vec<_> = report.parts.iter().map(|part| part.used).collect();
    assert_eq!(
        used,
        [[10, 0, 0], [20, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 0]]
    );
    assert_eq!(report.parts[1].name, "4:30 PM to 5:30 PM");
    let used = report.threads.iter();
    let used = used.map(|(thread, sum)| (&*thread.id, sum.tokens.output));
    assert_eq!(used.collect::<Vec<_>>(), [("other", 17), ("t", 7)]);
}

#[test]
fn codex_counts_custom_and_unknown_backends_by_day_but_not_against_the_plan() {
    let at = "2026-12-25T17:00:00Z";
    let now = "2026-12-25T20:00:00Z".parse().unwrap();
    let with_backend = |backend, output| Entry {
        backend,
        ..entry(at, Provider::Codex, "same", "/bakery", output)
    };
    let entries = [
        with_backend(Backend::Unknown, 10),
        with_backend(Backend::Custom("ollama".into()), 30),
        with_backend(Backend::BuiltIn, 20),
    ];
    let daily = Report::new(&entries, days(7, now, &TimeZone::UTC), None);
    assert_eq!(daily.total.tokens.output, 60);
    assert_eq!(daily.parts[6].used, [0, 69, 0]);
    let catalog = globe_engine::models::Catalog::loading();
    let names = daily.models.iter().map(|(model, _)| model.name(&catalog));
    assert_eq!(
        names.collect::<Vec<_>>(),
        ["ollama · same", "same", "same · unknown backend"]
    );
    let plan = Report::new(&entries, hours(now, &TimeZone::UTC), Some(Provider::Codex));
    assert_eq!(plan.total.tokens.output, 20);
    assert_eq!(plan.parts[2].used, [0, 23, 0]);
    assert_eq!(plan.models.len(), 1);
    assert_eq!(plan.threads[0].1.tokens.output, 20);
    assert_eq!(plan.projects[0].1.tokens.output, 20);
    let local = Report::new(
        &entries[..2],
        hours(now, &TimeZone::UTC),
        Some(Provider::Codex),
    );
    assert!(local.models.is_empty());
    assert!(local.total.tokens.is_zero());
}

#[test]
fn threads_can_be_told_apart_and_the_ones_that_are_gone_share_a_row() {
    let now: Timestamp = "2026-12-25T20:00:00Z".parse().unwrap();
    let mut entries = Vec::new();
    for (id, project, output) in [
        ("a", "/bakery", 900),
        ("b", "/notes", 800),
        ("c", "/bakery", 700),
        ("gone", "/old", 500),
        ("lost", "/old", 450),
    ] {
        let at = "2026-12-25T12:00:00Z";
        let mut entry = entry(at, Provider::Claude, "opus", project, output);
        entry.thread = id.into();
        entries.push(entry);
    }
    let titles = [
        ("a", "Fix the page"),
        ("b", "Fix the page"),
        ("c", "Prices"),
    ];
    let titles = titles.map(|(id, title)| (id.to_owned(), title.to_owned()));
    let titles = titles.into_iter().collect();
    let report = Report::new(&entries, days(7, now, &TimeZone::UTC), None);
    let shown = threads(&report, &titles);
    let names: Vec<_> = shown.iter().map(|row| &*row.name).collect();
    // Together, the two are more than any other.
    let expected = [
        "2 other threads",
        "Fix the page · bakery",
        "Fix the page · notes",
        "Prices",
    ];
    assert_eq!(names, expected);
    let opens: Vec<_> = shown.iter().map(|row| row.thread.as_deref()).collect();
    assert_eq!(opens, [None, Some("a"), Some("b"), Some("c")]);
    assert!(shown[3].tip.contains("In bakery"), "{}", shown[3].tip);
    let all: f64 = shown.iter().map(|row| row.share).sum();
    assert!((all - 1.).abs() < 1e-9);

    // A long list ends with what is left of it.
    for n in 0..20 {
        let mut entry = entries[0].clone();
        entry.thread = format!("t{n}");
        entries.push(entry);
    }
    let titles = (0..20)
        .map(|n| (format!("t{n}"), format!("Thread {n}")))
        .collect();
    let report = Report::new(&entries, days(7, now, &TimeZone::UTC), None);
    let shown = threads(&report, &titles);
    assert_eq!(shown.len(), ROWS + 1);
    assert_eq!(shown[ROWS].name, "15 more");
    let all: f64 = shown.iter().map(|row| row.share).sum();
    assert!((all - 1.).abs() < 1e-9);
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
            Report::new(&entries, range.parts(now, &TimeZone::UTC), None),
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

    // A row leads to its thread, and leaves Settings.
    let first = shell.read_with(cx, |shell, _| shell.spaces[0].threads[0].clone());
    let id = first.read_with(cx, |chat, _| chat.id().to_owned());
    let mut entry = entries[0].clone();
    entry.thread = id;
    let range = Range::Days(30);
    let report = Report::new(&[entry], range.parts(now, &TimeZone::UTC), None);
    cx.update(|_, cx| {
        let view = shell.read(cx).usage.clone();
        view.update(cx, |view, cx| {
            view.range = None;
            view.state = State::Read {
                reports: vec![(range, report)],
                never: false,
                unreadable: 0,
            };
            cx.notify();
        });
    });
    cx.run_until_parked();
    click(cx, "usage-thread-0");
    cx.run_until_parked();
    assert!(cx.debug_bounds("composer").is_some());
    assert!(shell.read_with(cx, |shell, _| shell.panel.is_none()));
}

#[gpui::test]
fn the_first_usage_read_includes_a_limit_reported_while_it_was_pending(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let resets = Timestamp::now().as_second() + 3600;
    cx.update(|_, cx| {
        let page = shell.read(cx).usage.clone();
        page.update(cx, |view, cx| view.open(cx));
        hear_five_hours(resets, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let State::Read { reports, .. } = &shell.usage.read(cx).state else {
            panic!("usage did not load");
        };
        assert_eq!(reports[0].0, Range::Limit(Provider::Claude, resets));
    });
}

/// The five hours of a limit are known only once somebody says when they end.
#[gpui::test]
fn the_page_follows_a_limit_that_starts_again(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    click(cx, "settings");
    cx.run_until_parked();
    click(cx, "usage-settings");
    cx.run_until_parked();
    let ranges = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, cx| match &shell.usage.read(cx).state {
            State::Read { reports, .. } => reports.iter().map(|(range, _)| *range).collect(),
            _ => Vec::new(),
        })
    };
    assert_eq!(ranges(cx).len(), 3);
    let now = Timestamp::now().as_second();
    for resets in [now + 60, now + 5 * 60 * 60] {
        cx.update(|_, cx| hear_five_hours(resets, cx));
        cx.run_until_parked();
        assert_eq!(ranges(cx).len(), 4);
        assert_eq!(ranges(cx)[0], Range::Limit(Provider::Claude, resets));
    }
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
    let button = cx.debug_bounds("new-thread").unwrap();
    let second = stop(cx, "Usage limit reached");
    assert!(cx.debug_bounds("limit-note").is_some());
    assert_eq!(cx.debug_bounds("new-thread").unwrap(), button);
    // The limit is over, and nothing else happened. Then it is reached again.
    cx.update(|_, cx| listed(Provider::Claude, Limits::default(), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("limit-note").is_none());
    cx.update(|_, cx| hear(100, cx));
    cx.run_until_parked();
    // Somebody is about to say something else there.
    let looks = |cx: &mut VisualTestContext| cx.update(|_, cx| second.read(cx).needs_a_look(cx));
    assert!(!looks(cx));
    cx.simulate_input("Or rather");
    cx.run_until_parked();
    assert!(cx.debug_bounds("limit-note").is_none());
    assert!(looks(cx));
    cx.simulate_keystrokes("secondary-a backspace");
    cx.run_until_parked();
    click(cx, "continue-all");
    cx.run_until_parked();
    assert!(cx.debug_bounds("limit-note").is_none());
    let waits = |cx: &VisualTestContext| {
        [&first, &other, &second]
            .map(|chat| chat.read_with(cx, |chat, _| chat.summary().goes_on_ms.is_some()))
    };
    assert_eq!(waits(cx), [true, false, true]);
    let asks = |cx: &VisualTestContext| {
        [&first, &other, &second].map(|chat| chat.read_with(cx, |chat, _| chat.asks_later()))
    };
    assert_eq!(asks(cx), [true, false, true], "nobody is there to answer");
    // One look before going to bed, with a way to take all of it back. Nobody is asked
    // again after that.
    assert!(cx.debug_bounds("later-note").is_some());
    click(cx, "stay-all");
    cx.run_until_parked();
    assert_eq!(waits(cx), [false; 3]);
    assert!(cx.debug_bounds("later-note").is_none());
    assert!(cx.debug_bounds("limit-note").is_none());
    // Undo is where the button was, and the second half of a double click is no answer.
    let later = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    };
    click(cx, "undo-stay-all");
    cx.run_until_parked();
    assert_eq!(waits(cx), [false; 3]);
    // One click too many costs nothing.
    later(cx);
    click(cx, "undo-stay-all");
    cx.run_until_parked();
    assert_eq!(waits(cx), [true, false, true]);
    assert!(cx.debug_bounds("stayed-note").is_none());
    // Whoever puts one away has decided about it, and Undo leaves that alone.
    click(cx, "stay-all");
    cx.run_until_parked();
    let settle = |chat: &gpui::Entity<crate::chat::Chat>, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| chat.toggle_settled(cx));
        cx.run_until_parked();
    };
    settle(&first, cx);
    later(cx);
    click(cx, "undo-stay-all");
    cx.run_until_parked();
    assert_eq!(waits(cx), [false, false, true]);
    settle(&first, cx);
    first.update_in(cx, |chat, window, cx| {
        let at_ms = second.read(cx).summary().goes_on_ms.unwrap();
        chat.go_on_after_all(at_ms, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(waits(cx), [true, false, true]);
    // So has whoever gave one another time and then took that back in the thread itself.
    let give = |chat: &gpui::Entity<crate::chat::Chat>, cx: &mut VisualTestContext| {
        chat.update_in(cx, |chat, window, cx| {
            let hour = crate::usage::now().as_millisecond() + 3_600_000;
            chat.go_on_after_all(hour.try_into().unwrap(), window, cx);
        });
        cx.run_until_parked();
    };
    click(cx, "stay-all");
    cx.run_until_parked();
    give(&first, cx);
    first.update(cx, |chat, cx| chat.stay_here(cx));
    cx.run_until_parked();
    later(cx);
    click(cx, "undo-stay-all");
    cx.run_until_parked();
    assert_eq!(waits(cx), [false, false, true]);
    give(&first, cx);
    click(cx, "stay-all");
    cx.run_until_parked();
    click(cx, "close-stayed");
    cx.run_until_parked();
    assert_eq!(waits(cx), [false; 3]);
    assert!(cx.debug_bounds("stayed-note").is_none());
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
    assert!(
        cx.debug_bounds("queue-resume").is_none(),
        "it would only meet the limit again"
    );
    click(cx, "queue-stay");
    cx.run_until_parked();
    assert_eq!(line(cx), "1 paused · You've hit your weekly limit");
    assert!(cx.debug_bounds("queue-stay").is_none());
    assert!(cx.debug_bounds("go-on-later").is_some());

    // What was written for another effort waits for one more yes, and keeps its time.
    click(cx, "go-on-later");
    cx.run_until_parked();
    assert!(cx.debug_bounds("queue-adopt").is_none());
    click(cx, "choose-model");
    click(cx, "effort-low");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("queue-stay").is_none(), "it would not go");
    let there = cx.debug_bounds("queue-adopt").unwrap().center();
    cx.simulate_click(there, Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("queue-adopt").is_none());
    // A second click sends nothing.
    cx.simulate_click(there, Default::default());
    cx.run_until_parked();
    let says = line(cx);
    assert!(days.contains(&&*says), "{says}");
    click(cx, "queue-stay");
    cx.run_until_parked();

    // The same with keys. The button goes away with the press, and the keys go on.
    // Remove, Edit and Resume come before it.
    cx.simulate_keystrokes("escape shift-tab shift-tab shift-tab shift-tab enter");
    let keystroke = Keystroke::parse("enter").unwrap();
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();
    assert!(cx.debug_bounds("go-on-later").is_none());
    let draft =
        |cx: &mut VisualTestContext| cx.update(|_, cx| chat.read(cx).draft_text(cx).unwrap());
    cx.simulate_input("And then");
    cx.run_until_parked();
    assert_eq!(draft(cx), "And then");
    // Escape leads back from any button.
    cx.simulate_keystrokes("shift-tab");
    cx.simulate_input(" nowhere");
    cx.simulate_keystrokes("escape");
    cx.simulate_input(" this");
    cx.run_until_parked();
    assert_eq!(draft(cx), "And then this");
}
