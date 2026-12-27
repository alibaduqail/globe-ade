use crate::{
    shell::{
        Shell,
        board::tests::open,
        connect::tests::{compare, joined, state},
        settings::Panel,
        tests::click,
    },
    spaces::Settings,
};
use globe_engine::board::{Say, Seat, Team};
use globe_host::connect::State;
use gpui::{Entity, TestAppContext, VisualTestContext};

fn shows(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    crate::shell::board::tests::shows(cx, selector)
}

/// What the window asked of the host about the name since the last call.
fn said(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Say> {
    shell.update(cx, |shell, _| std::mem::take(&mut shell.username.said))
}

fn hear(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    name: Option<&str>,
    problem: Option<&str>,
) {
    let (name, problem) = (name.map(String::from), problem.map(String::from));
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.hear_name(name, problem, w, cx)));
    cx.run_until_parked();
}

fn named(name: &str) -> [Say; 1] {
    [Say::Name(Some(name.into()))]
}

#[gpui::test]
fn the_name_is_checked_and_the_host_keeps_it(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update(cx, |shell, _| {
        let seat = Seat {
            name: "builder".into(),
            ..Seat::default()
        };
        shell.spaces[0].project.profile.team = Some(Team {
            seats: vec![seat],
            ..Team::default()
        });
    });
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.open_settings(w, cx)));
    click(cx, "username");
    said(&shell, cx);
    for wrong in ["main", "builder", "two words"] {
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input(wrong);
        assert!(shows(cx, "username-problem"), "{wrong}");
        cx.simulate_keystrokes("enter");
        assert_eq!(said(&shell, cx), [], "{wrong}");
    }
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("@Sam");
    click(cx, "username-save");
    assert_eq!(said(&shell, cx), named("sam"));
    hear(&shell, cx, None, Some("Globe couldn’t save this name."));
    assert!(shows(cx, "username-problem"));
    click(cx, "username-save");
    assert_eq!(said(&shell, cx), named("sam"));
    hear(&shell, cx, Some("sam"), None);
    assert!(!shows(cx, "username-problem"));

    // Nobody has to have a name.
    click(cx, "username-field");
    cx.simulate_keystrokes("secondary-a backspace enter");
    assert_eq!(said(&shell, cx), named(""));
}

#[gpui::test]
fn a_name_from_the_settings_moves_to_the_host_once(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |shell, _| {
        shell.preferences = Some(file.clone());
        shell.username = super::Username::kept("sam".into());
        shell.save();
    });
    let kept = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        Settings::load(&file).unwrap().username
    };
    assert_eq!(kept(cx), "sam");
    hear(&shell, cx, None, None);
    assert_eq!(said(&shell, cx), named("sam"));
    // It stays until the host has it.
    assert_eq!(kept(cx), "sam");
    hear(&shell, cx, Some("sam"), None);
    assert_eq!(kept(cx), "");
    // Another one, from the phone.
    hear(&shell, cx, Some("alex"), None);
    assert_eq!(said(&shell, cx), []);
}

#[gpui::test]
fn whoever_signed_in_is_asked_for_a_name_once(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let status = |shell: &Entity<Shell>, cx: &mut VisualTestContext, status| {
        cx.update(|w, cx| shell.update(cx, |shell, cx| shell.hear_connect(status, w, cx)));
        cx.run_until_parked();
    };
    hear(&shell, cx, None, None);
    status(&shell, cx, state(State::Waiting));
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.open_panel(Panel::Phone, w, cx)));
    cx.run_until_parked();
    assert!(shows(cx, "username-question"));
    // Nothing is beside a code to compare.
    status(&shell, cx, compare(1, "123456"));
    assert!(!shows(cx, "username-question"));
    status(&shell, cx, joined(Vec::new()));
    said(&shell, cx);
    // The name of the account is there already.
    click(cx, "username-save");
    assert_eq!(said(&shell, cx), named("octocat"));
    click(cx, "username-skip");
    assert_eq!(said(&shell, cx), named(""));
    hear(&shell, cx, Some(""), None);
    assert!(!shows(cx, "username-question"));
}

#[gpui::test]
fn without_a_host_there_is_no_page_for_the_name(cx: &mut TestAppContext) {
    let (shell, cx) = crate::shell::tests::setup(cx);
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.select_panel(Panel::Phone, w, cx)));
    cx.run_until_parked();
    assert!(shows(cx, "phone") && !shows(cx, "username"));
}
