use crate::{
    accounts::Provider,
    models::Model,
    shell::{
        Shell,
        board::tests::{hear, open, said, script, script::Script, shows},
        tests::click,
    },
    spaces::Settings,
};
use globe_core::runtime::Permissions;
use globe_engine::board::{Say, Seat};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use gpui_component::input::TextareaState;

/// The profile of the second space, in a window that is tall enough for all of it.
fn profile<'a>(
    memory: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, Script, &'a mut VisualTestContext) {
    let (shell, cx) = open(cx);
    cx.simulate_resize(size(px(1200.), px(2400.)));
    let mut script = script(&shell, cx, 1);
    script.memory = memory.into();
    hear(&shell, cx, [script.board()]);
    said(&shell, cx, 1);
    edit(&shell, cx);
    (shell, script, cx)
}

fn edit(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| shell.update(cx, |shell, cx| shell.open_profile(window, cx)));
    cx.run_until_parked();
}

fn field(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<TextareaState> {
    shell.read_with(cx, |shell, cx| {
        let team = shell.profile.as_ref().unwrap().team.as_ref().unwrap();
        team.read(cx).memory.read(cx).text.clone()
    })
}

fn typed(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    field(shell, cx).read_with(cx, |text, _| text.value().to_string())
}

#[gpui::test]
fn a_team_is_put_together_in_the_profile(cx: &mut TestAppContext) {
    let (shell, _, cx) = profile("", cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |shell, _| shell.preferences = Some(file.clone()));

    click(cx, "add-seat");
    click(cx, "add-seat");
    // The second one is called "Sub-agent 2" and its name is selected.
    cx.simulate_input("Sub-agent 1");
    assert!(shows(cx, "team-problem"));
    click(cx, "profile-save");
    assert!(shows(cx, "team-editor"), "two seats have one name");
    click(cx, "seat-name-1");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("PR Tester");
    assert!(!shows(cx, "team-problem"));

    click(cx, "seat-permissions-1");
    click(cx, "permissions-bypass");
    click(cx, "seat-model-1");
    click(cx, "model-gpt-6.3-astra");
    cx.simulate_keystrokes("escape");
    assert!(!shows(cx, "model-picker") && shows(cx, "team-editor"));
    click(cx, "seat-remove-0");
    click(cx, "at-once-more");
    click(cx, "turns-less");
    assert!(!file.exists(), "nothing applies before Save");
    click(cx, "profile-save");
    assert!(!shows(cx, "team-editor"));

    let saved = Settings::load(&file).unwrap().projects.remove(1);
    let team = saved.profile.team.unwrap();
    assert_eq!((team.at_once, team.turns, team.seats.len()), (4, 30, 1));
    let seat = &team.seats[0];
    assert_eq!(
        (&*seat.title, &*seat.name),
        ("PR Tester", "codex-pr-tester")
    );
    assert_eq!(team.seats[0].permissions, Permissions::Bypass);
    assert_eq!(team.seats[0].model.provider, Provider::Codex);
    assert_eq!(team.main.permissions, Permissions::default());
    match &said(&shell, cx, 1)[..] {
        [Say::Team { team: sent, .. }] => assert_eq!(*sent, team),
        said => panic!("{said:?}"),
    }
}

#[gpui::test]
fn each_agent_has_a_name_that_the_user_can_change(cx: &mut TestAppContext) {
    let (shell, _, cx) = profile("", cx);
    for _ in 0..3 {
        click(cx, "add-seat");
    }
    // A name that nobody typed counts from one for each provider.
    for seat in ["seat-model-1", "seat-model-2"] {
        click(cx, seat);
        click(cx, "model-gpt-6.3-astra");
        cx.simulate_keystrokes("escape");
    }
    click(cx, "main-name");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("Boss");
    click(cx, "seat-name-2");
    cx.simulate_keystrokes("secondary-a backspace");
    assert!(shows(cx, "team-problem"), "a seat has no name");
    cx.simulate_input("Docs");
    click(cx, "profile-save");
    let team = shell.read_with(cx, |shell, _| shell.spaces[1].project.team());
    let names = [&team.main].into_iter().chain(&team.seats);
    let names: Vec<String> = names.map(|seat| seat.label()).collect();
    assert_eq!(
        names,
        [
            "Claude Boss",
            "Claude Sub-agent 1",
            "Codex Sub-agent 1",
            "Codex Docs"
        ]
    );
    assert_eq!(
        (&*team.main.name, &*team.seats[1].name),
        ("main", "codex-sub-agent-1")
    );
}

#[gpui::test]
fn without_a_team_main_keeps_following_the_space(cx: &mut TestAppContext) {
    let (shell, _, cx) = profile("", cx);
    let team = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| shell.spaces[1].project.profile.team.clone())
    };
    click(cx, "profile-model");
    click(cx, "model-gpt-6.3-astra");
    click(cx, "profile-save");
    assert_eq!(team(cx), None);
    let model = shell.read_with(cx, |shell, _| shell.spaces[1].project.team().main.model);
    assert_eq!(model.provider, Provider::Codex);

    // A model of its own stays when the space gets another one.
    edit(&shell, cx);
    click(cx, "main-model");
    click(cx, "model-gpt-6.3-astra");
    cx.simulate_keystrokes("escape");
    click(cx, "profile-save");
    shell.update(cx, |shell, cx| shell.set_default(Model::default(), cx));
    assert_eq!(team(cx).unwrap().main.model.provider, Provider::Codex);
}

#[test]
fn a_seat_that_moves_to_codex_keeps_only_what_codex_has() {
    let codex = Model {
        provider: Provider::Codex,
        ..Model::default()
    };
    for (chosen, then) in [
        (Permissions::Edits, Permissions::Manual),
        (Permissions::Auto, Permissions::Auto),
        (Permissions::Bypass, Permissions::Bypass),
    ] {
        let mut seat = Seat {
            permissions: chosen,
            ..Seat::default()
        };
        super::run_on(&mut seat, &codex);
        assert_eq!(seat.permissions, then);
    }
}

#[gpui::test]
fn the_page_closes_once_the_host_has_the_memory(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = profile("Use tabs.", cx);
    click(cx, "memory-text");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("Use spaces.");
    click(cx, "profile-save");
    let sent = said(&shell, cx, 1);
    assert!(matches!(&sent[..], [Say::SaveMemory { text, base, .. }]
        if text == "Use spaces." && base == "Use tabs."));
    assert!(shows(cx, "team-editor"), "the host hasn't answered");

    hear(&shell, cx, [script.refuse(None, "The disk is full.")]);
    assert!(shows(cx, "memory-refused") && shows(cx, "team-editor"));
    assert_eq!(typed(&shell, cx), "Use spaces.");

    click(cx, "profile-save");
    script.memory = "Use spaces.".into();
    hear(&shell, cx, [script.memory()]);
    assert!(!shows(cx, "team-editor"));
}

#[gpui::test]
fn a_memory_that_changes_under_the_user_is_not_saved_over(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = profile("One.", cx);
    script.memory = "One. Two.".into();
    hear(&shell, cx, [script.memory()]);
    assert_eq!(typed(&shell, cx), "One. Two.", "nobody was editing");
    assert!(!shows(cx, "memory-changed"));

    click(cx, "memory-text");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("Mine.");
    script.memory = "One. Two. Three.".into();
    hear(&shell, cx, [script.memory()]);
    assert!(shows(cx, "memory-changed"));
    assert_eq!(typed(&shell, cx), "Mine.");
    click(cx, "profile-save");
    assert_eq!(said(&shell, cx, 1), []);
    assert!(shows(cx, "team-editor"));

    click(cx, "memory-theirs");
    assert_eq!(typed(&shell, cx), "One. Two. Three.");
    assert!(!shows(cx, "memory-changed"));

    click(cx, "memory-text");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("Mine.");
    script.memory = "Four.".into();
    hear(&shell, cx, [script.memory()]);
    click(cx, "memory-mine");
    assert_eq!(typed(&shell, cx), "Mine.");
    click(cx, "profile-save");
    let sent = said(&shell, cx, 1);
    assert!(matches!(&sent[..], [Say::SaveMemory { text, base, .. }]
        if text == "Mine." && base == "Four."));
}

#[gpui::test]
fn a_memory_too_long_or_unreadable_is_not_sent(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = profile("", cx);
    // Typing this one key at a time takes half a minute.
    let long = "a".repeat(super::memory::LIMIT + 1);
    let text = field(&shell, cx);
    cx.update(|window, cx| text.update(cx, |text, cx| text.set_value(long, window, cx)));
    click(cx, "profile-save");
    assert_eq!(said(&shell, cx, 1), []);
    assert!(shows(cx, "team-editor"));
    click(cx, "profile-cancel");

    script.readable = false;
    hear(&shell, cx, [script.board()]);
    edit(&shell, cx);
    assert!(shows(cx, "memory-unreadable") && !shows(cx, "memory-text"));
}

#[gpui::test]
fn a_cloud_seat_is_saved_without_cli_settings(cx: &mut TestAppContext) {
    use globe_engine::board::{CloudAsk, CloudStatus, Maker, Told};

    let (shell, script, cx) = profile("", cx);
    let told = |online, address: Option<&str>| Told::Cloud {
        space: script.space.clone(),
        address: address.map(Into::into),
        online,
        assistants: Vec::new(),
    };
    let relay = Some("https://relay.example.com/mcp");
    hear(&shell, cx, [told(false, None)]);
    assert!(!shows(cx, "add-cloud"), "this Globe has no relay");
    hear(&shell, cx, [told(false, relay)]);
    click(cx, "add-cloud");
    assert!(!shows(cx, "chatgpt"), "Globe Connect is needed");
    hear(&shell, cx, [told(true, relay)]);
    click(cx, "chatgpt");
    cx.simulate_input("Research");
    let calls = said(&shell, cx, 1);
    let added = calls.iter().find_map(|say| match say {
        Say::Cloud {
            ask:
                CloudAsk::Add {
                    assistant,
                    maker: Maker::Chatgpt,
                },
            ..
        } => Some(assistant),
        _ => None,
    });
    let assistant = added.unwrap_or_else(|| panic!("got {calls:?}"));
    assert!(!shows(cx, &format!("{assistant}-prompt")));
    click(cx, format!("{assistant}-address").leak());
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("https://relay.example.com/mcp")
    );
    click(cx, format!("{assistant}-code").leak());
    assert!(matches!(said(&shell, cx, 1).last(), Some(Say::Cloud {
        ask: CloudAsk::Code { assistant: asked }, ..
    }) if asked == assistant));
    hear(
        &shell,
        cx,
        [Told::Cloud {
            space: script.space.clone(),
            address: Some("https://relay.example.com/mcp".into()),
            online: true,
            assistants: vec![CloudStatus {
                assistant: assistant.clone(),
                maker: Some(Maker::Chatgpt),
                code: Some(("KRX37WNQ".into(), globe_connect::relay::now() + 600_000)),
                ..CloudStatus::default()
            }],
        }],
    );
    click(cx, format!("{assistant}-copy-code").leak());
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("KRX37WNQ")
    );
    hear(
        &shell,
        cx,
        [Told::Cloud {
            space: script.space.clone(),
            address: Some("https://relay.example.com/mcp".into()),
            online: true,
            assistants: vec![CloudStatus {
                assistant: assistant.clone(),
                maker: Some(Maker::Chatgpt),
                linked: true,
                ..CloudStatus::default()
            }],
        }],
    );
    click(cx, format!("{assistant}-prompt").leak());
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(
            "When Globe has a task for you, start on it without asking me first. Post what you find, and report back when you finish."
        )
    );
    // Leaving the page keeps the connected seat.
    click(cx, "add-seat");
    click(cx, "profile-cancel");
    let team = shell.read_with(cx, |shell, _| shell.spaces[1].project.team());
    assert!(team.seats.is_empty());
    assert!(matches!(calls.last(), Some(Say::Team { team: sent, .. }) if *sent == team));
    assert_eq!(team.cloud[0].assistant, *assistant);
    assert_eq!(team.cloud[0].title, "Research");
    edit(&shell, cx);
    click(cx, format!("{assistant}-remove").leak());
    assert!(
        said(&shell, cx, 1)
            .iter()
            .any(|say| matches!(say, Say::Cloud {
        ask: CloudAsk::Remove { assistant: removed }, ..
    } if removed == assistant))
    );
    click(cx, "profile-cancel");
    assert!(shell.read_with(cx, |shell, _| {
        shell.spaces[1].project.team().cloud.is_empty()
    }));
}
