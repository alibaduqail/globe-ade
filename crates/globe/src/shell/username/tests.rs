use crate::{
    shell::{
        board::tests::{open, said, shows},
        settings::Panel,
        tests::click,
    },
    spaces::Settings,
};
use globe_engine::board::{Say, Seat, Team};
use gpui::TestAppContext;

#[gpui::test]
fn the_name_is_checked_saved_and_told_to_every_board(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |shell, _| {
        shell.preferences = Some(file.clone());
        let seat = Seat {
            name: "builder".into(),
            ..Seat::default()
        };
        shell.spaces[0].project.profile.team = Some(Team {
            seats: vec![seat],
            ..Team::default()
        });
    });
    for space in [0, 1] {
        said(&shell, cx, space);
    }
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.open_settings(w, cx)));
    click(cx, "username");
    for wrong in ["main", "builder", "two words"] {
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input(wrong);
        assert!(shows(cx, "username-problem"), "{wrong}");
        cx.simulate_keystrokes("enter");
        assert!(!file.exists(), "{wrong}");
    }
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("@Sam");
    click(cx, "username-save");
    assert_eq!(Settings::load(&file).unwrap().username, "sam");
    for space in [0, 1] {
        let said = said(&shell, cx, space);
        assert!(matches!(&said[..], [Say::Team { user, .. }] if user == "sam"));
    }

    // Nobody has to have a name.
    click(cx, "username-field");
    cx.simulate_keystrokes("secondary-a backspace enter");
    assert_eq!(Settings::load(&file).unwrap().username, "");
}

#[gpui::test]
fn without_a_host_there_is_no_page_for_the_name(cx: &mut TestAppContext) {
    let (shell, cx) = crate::shell::tests::setup(cx);
    cx.update(|w, cx| shell.update(cx, |shell, cx| shell.select_panel(Panel::Phone, w, cx)));
    cx.run_until_parked();
    assert!(shows(cx, "phone") && !shows(cx, "username"));
}
