use super::Shell;
use crate::{accounts::Provider, spaces::Settings};
use globe_core::runtime::Permissions;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

fn setup(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (root, cx) = cx.add_window_view(crate::root);
    let shell = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.update(|_, app| app.set_reduce_motion(true));
    cx.run_until_parked();
    (shell, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    assert!(
        bounds.right() <= px(720.) && bounds.bottom() <= px(500.),
        "{selector} outside window at {bounds:?}"
    );
    cx.simulate_click(bounds.center(), Modifiers::default());
}

/// Presses a line of the menu that the thread's name opens.
fn pick(cx: &mut VisualTestContext, line: &'static str) {
    click(cx, "thread-name");
    cx.run_until_parked();
    click(cx, line);
}

#[gpui::test]
fn project_workspace_overrides_are_explicit_and_inheritance_refreshes_on_reopen(
    cx: &mut TestAppContext,
) {
    use crate::spaces::ThreadEnvMode;
    use globe_engine::thread::WorkspaceChoice::{NewWorktree, Project};
    use std::fs;

    let (shell, w) = setup(cx);
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    fs::create_dir(&folder).unwrap();
    let config = folder.join("t3.json");
    fs::write(&config, r#"{"defaultThreadEnvMode":"local","permissions":"Bypass","scripts":[{"name":"Setup","command":"touch ran","runOnWorktreeCreate":true}]}"#).unwrap();
    let file = dir.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![folder.clone()]));
    w.run_until_parked();
    let selected = |w: &VisualTestContext| {
        shell.read_with(w, |s, cx| {
            let space = &s.spaces[s.active];
            let thread = s
                .engine
                .thread(space.threads[space.selected].read(cx).id())
                .unwrap();
            thread.read(|t| (t.workspace_choice(), t.record().permissions, t.vacant()))
        })
    };
    let saved = || Settings::load(&file).unwrap().projects[1].profile.workspace;
    let choose = |w: &mut VisualTestContext, button: &'static str, save: bool| {
        click(w, "space-menu");
        click(w, "profile");
        click(w, button);
        click(
            w,
            if save {
                "profile-save"
            } else {
                "profile-cancel"
            },
        );
        w.run_until_parked();
    };
    let new_thread = |w: &mut VisualTestContext| {
        w.update(|window, cx| shell.update(cx, |s, cx| s.new_in_project(window, cx)));
        w.run_until_parked();
    };
    assert_eq!(selected(w), (Project, Permissions::Manual, true));
    assert_eq!(saved(), None);
    choose(w, "profile-workspace-worktree", false);
    assert_eq!(selected(w).0, Project);
    assert_eq!(saved(), None);
    choose(w, "profile-workspace-worktree", true);
    assert_eq!(selected(w), (NewWorktree, Permissions::Manual, true));
    assert_eq!(saved(), Some(ThreadEnvMode::Worktree));
    choose(w, "profile-workspace-local", true);
    assert_eq!(saved(), Some(ThreadEnvMode::Local));
    fs::write(&config, r#"{"defaultThreadEnvMode":"worktree"}"#).unwrap();
    choose(w, "profile-workspace-inherit", true);
    assert_eq!(saved(), None);
    assert_eq!(
        selected(w).0,
        Project,
        "the open project keeps its original snapshot"
    );

    w.simulate_input("Keep my draft");
    w.run_until_parked();
    choose(w, "profile-workspace-worktree", true);
    assert_eq!(selected(w), (Project, Permissions::Manual, false));
    new_thread(w);
    assert_eq!(selected(w), (NewWorktree, Permissions::Manual, true));
    choose(w, "profile-workspace-inherit", true);
    assert_eq!(selected(w).0, Project);
    w.update(|window, cx| shell.update(cx, |s, cx| s.remove(s.spaces[s.active].id(), window, cx)));
    w.run_until_parked();
    click(w, "undo");
    w.run_until_parked();
    assert_eq!(selected(w), (NewWorktree, Permissions::Manual, true));
    assert!(!folder.join("ran").exists());
}

/// Somebody who always plans first says so once.
#[gpui::test]
fn new_threads_start_on_what_the_space_says(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let threads = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let ids = s.spaces[0].threads.iter().map(|chat| chat.read(cx).id());
            let threads = ids.map(|id| s.engine.thread(id).unwrap());
            let on = threads.map(|thread| thread.record().permissions);
            on.collect::<Vec<_>>()
        })
    };
    let choose = |cx: &mut VisualTestContext, selectors: &[&'static str]| {
        click(cx, "space-menu");
        click(cx, "profile");
        for selector in selectors {
            click(cx, selector);
        }
        click(cx, "profile-save");
    };
    choose(cx, &["profile-Plan"]);
    assert_eq!(threads(cx), [Permissions::Plan]);
    // An empty one is still empty, and takes no row.
    click(cx, "new-thread");
    assert_eq!(threads(cx), [Permissions::Plan]);
    cx.simulate_input("Something");
    click(cx, "new-thread");
    assert_eq!(threads(cx), [Permissions::Plan; 2]);

    // What was begun keeps what it has.
    choose(cx, &["profile-Auto"]);
    assert_eq!(threads(cx), [Permissions::Auto, Permissions::Plan]);
    choose(cx, &["profile-Plan"]);

    // Codex supports auto-accept edits. Claude’s native plan permission is provider specific.
    let newest = |cx: &VisualTestContext| threads(cx)[0];
    for (button, chosen) in [
        ("profile-Plan", Permissions::Plan),
        ("profile-Edits", Permissions::Edits),
    ] {
        choose(cx, &[button]);
        assert_eq!(threads(cx), [chosen, Permissions::Plan]);
        choose(cx, &["profile-model", "model-gpt-6.3-astra"]);
        let supported = if chosen == Permissions::Edits {
            Permissions::Edits
        } else {
            Permissions::Manual
        };
        assert_eq!(threads(cx), [supported, Permissions::Manual]);
        choose(cx, &["profile-model", "model-opus"]);
        assert_eq!(threads(cx), [chosen, Permissions::Plan]);
    }

    // The same for a thread that alone is on Codex. It goes on following the space.
    choose(cx, &["profile-Auto"]);
    click(cx, "choose-model");
    click(cx, "model-gpt-6.3-astra");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(newest(cx), Permissions::Auto);
    choose(cx, &["profile-Plan"]);
    assert_eq!(newest(cx), Permissions::Manual);
    choose(cx, &["profile-Auto"]);
    assert_eq!(newest(cx), Permissions::Auto);
    choose(cx, &["profile-Plan"]);
    click(cx, "choose-model");
    click(cx, "model-opus");
    assert_eq!(newest(cx), Permissions::Plan);
}

#[gpui::test]
fn a_space_profile_is_one_edit_and_keeps_the_folder(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    let original = shell.update(cx, |s, _| {
        s.preferences = Some(file.clone());
        s.spaces[0].project.clone()
    });
    click(cx, "space-menu");
    click(cx, "profile");
    cx.simulate_input("  Side project  ");
    click(cx, "profile-symbol-9");
    // Only Claude Code can plan first.
    assert!(cx.debug_bounds("profile-Plan").is_some());
    click(cx, "profile-Auto");
    click(cx, "profile-model");
    click(cx, "model-gpt-6.3-astra");
    assert!(cx.debug_bounds("model-picker").is_none());
    assert!(cx.debug_bounds("profile-Plan").is_none());
    assert!(!file.exists());
    click(cx, "profile-save");
    assert!(cx.debug_bounds("composer").is_some());
    let saved = Settings::load(&file).unwrap().projects.remove(0);
    assert_eq!(saved.root, original.root);
    assert_eq!(saved.theme, original.theme);
    assert_eq!(saved.name(), "Side project");
    assert_eq!(saved.profile.symbol, "⚑");
    assert_eq!(saved.profile.model.provider, Provider::Codex);
    assert_eq!(saved.profile.permissions, Permissions::Auto);
    let starts_on = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let thread = s.spaces[0].threads[0].read(cx).id().to_owned();
            let thread = s.engine.thread(&thread).unwrap();
            thread.record().permissions
        })
    };
    // The empty thread on screen follows, and so does the next one.
    assert_eq!(starts_on(cx), Permissions::Auto);
    shell.read_with(cx, |s, cx| {
        assert_eq!(
            s.spaces[0].threads[0].read(cx).model(cx),
            saved.profile.model
        );
    });

    click(cx, "space-0");
    cx.simulate_input("Discard me");
    click(cx, "profile-model");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("profile-name").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("composer").is_some());
    shell.read_with(cx, |s, _| assert_eq!(s.spaces[0].project, saved));

    click(cx, "settings");
    click(cx, "spaces");
    click(cx, "edit-profile");
    cx.simulate_keystrokes("secondary-a backspace");
    click(cx, "profile-symbol-0");
    click(cx, "profile-save");
    assert!(cx.debug_bounds("edit-profile").is_some());
    let reset = Settings::load(&file).unwrap().projects.remove(0);
    assert_eq!(reset.name(), original.name());
    assert!(reset.profile.symbol.is_empty());
    assert_eq!(reset.profile.model.provider, Provider::Codex);
}

#[gpui::test]
fn a_profile_opened_during_a_rename_keeps_the_confirmed_title_unless_edited(
    cx: &mut TestAppContext,
) {
    use crate::shell::project_save::Change;
    use globe_engine::engine::{cli::project_update::Edit, space_id};

    let (shell, w) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.use_storage(storage.path().to_owned(), window, cx);
            s.preferences = Some(file.clone());
        })
    });
    for (title, typed) in [("Reviewed", None), ("Second rename", Some("My edit"))] {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let project = &s.spaces[s.active].project;
                let rename = Edit {
                    project: space_id(&project.root),
                    before: project.name(),
                    title: Some(title.into()),
                    model: None,
                };
                s.save_project_change(Change::Update(Box::new(rename)), window, cx, |r| r.unwrap());
                s.open_profile(window, cx);
                if let Some(text) = typed {
                    s.profile.as_ref().unwrap().name.update(cx, |field, cx| {
                        field.set_value(text, window, cx);
                    });
                }
            })
        });
        w.run_until_parked();
        assert_eq!(Settings::load(&file).unwrap().projects[0].name(), title);
        click(w, "profile-symbol-9");
        click(w, "profile-save");
        w.run_until_parked();
        let saved = Settings::load(&file).unwrap().projects.remove(0);
        assert_eq!(saved.name(), typed.unwrap_or(title));
        assert_eq!(saved.profile.symbol, "⚑");
    }
}

#[gpui::test]
fn changing_swipe_order_preserves_the_selected_space_and_its_page(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |s, _| s.preferences = Some(file.clone()));
    let folder = storage.path().canonicalize().unwrap();
    click(cx, "space-menu");
    click(cx, "open-folder");
    cx.simulate_path_prompt_response(|_| Some(vec![folder.clone()]));
    cx.run_until_parked();
    click(cx, "graph-toggle");
    click(cx, "settings");
    click(cx, "spaces");
    click(cx, "space-up-1");
    let saved = Settings::load(&file).unwrap();
    assert_eq!(saved.projects[0].root, folder);
    assert_eq!(saved.active, 0);
    click(cx, "space-up-1");
    let saved = Settings::load(&file).unwrap();
    assert_eq!(saved.projects[1].root, folder);
    assert_eq!(saved.active, 1);
    click(cx, "done");
    assert!(cx.debug_bounds("back").is_some());
    click(cx, "space-0");
    assert!(cx.debug_bounds("composer").is_some());
}

#[gpui::test]
fn the_switcher_shows_background_work_and_keeps_the_active_space_visible(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let folders = (0..8)
        .map(|i| {
            let folder = storage.path().join(format!("Space {i}"));
            std::fs::create_dir(&folder).unwrap();
            folder
        })
        .collect();
    shell.update(cx, |s, cx| {
        s.sidebar_width = px(220.);
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "space-menu");
    click(cx, "open-folder");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(folders));
    cx.run_until_parked();
    let last = cx.debug_bounds("space-8").unwrap();
    assert!(last.right() <= cx.debug_bounds("more-spaces").unwrap().left());
    assert!(cx.debug_bounds("space-status-8").is_none());
    let start = |i: usize, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.spaces[i].threads[0]
                    .update(cx, |chat, cx| chat.receive_partial_reply(window, cx));
            })
        });
        cx.run_until_parked();
    };
    start(8, cx);
    click(cx, "space-0");
    assert!(cx.debug_bounds("space-status-8").is_some());
    assert!(cx.debug_bounds("space-status-1").is_none());
    // An agent brings its space into the switcher.
    assert!(cx.debug_bounds("space-6").is_none());
    start(6, cx);
    assert!(cx.debug_bounds("space-status-6").is_some());
    click(cx, "space-8");
    assert_eq!(shell.read_with(cx, |s, _| s.active), 8);
}

#[gpui::test]
fn overrides_stay_with_their_thread_and_pins_stay_with_their_space(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    let selected = |w: &VisualTestContext| {
        shell.read_with(w, |s, cx| {
            let space = &s.spaces[s.active];
            let chat = space.threads[space.selected].read(cx);
            (
                s.active,
                chat.model(cx).provider,
                chat.summary().pinned,
                chat.id().to_owned(),
            )
        })
    };
    click(w, "space-menu");
    click(w, "profile");
    click(w, "profile-model");
    click(w, "model-gpt-6.2-sol");
    click(w, "profile-save");
    assert_eq!(selected(w).1, Provider::Codex);
    click(w, "choose-model");
    click(w, "model-opus");
    w.simulate_keystrokes("escape");
    pick(w, "pin");
    assert!(w.debug_bounds("pinned-threads").is_some());
    let first = selected(w);
    assert_eq!(first.1, Provider::Claude);
    assert!(first.2);
    click(w, "new-thread");
    assert_eq!(selected(w).1, Provider::Codex);
    assert_ne!(first.3, selected(w).3);
    click(w, "thread-1");
    assert_eq!(selected(w), first);
    assert_eq!(
        Settings::load(&file).unwrap().projects[0]
            .last_thread
            .as_ref(),
        Some(&first.3)
    );
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![storage.path().to_owned()]));
    w.run_until_parked();
    assert_eq!(selected(w).0, 1);
    assert!(!selected(w).2);
    assert!(w.debug_bounds("pinned-threads").is_none());
    w.simulate_keystrokes("secondary-alt-1");
    assert_eq!(selected(w), first);
    click(w, "choose-model");
    click(w, "model-gpt-6.2-sol");
    // The panel stays open after a choice, so that the effort can be set as well.
    assert!(w.debug_bounds("model-picker").is_some());
    w.simulate_keystrokes("escape");
    assert_eq!((selected(w).0, selected(w).1), (0, Provider::Codex));
    w.simulate_keystrokes("f6");
    assert_eq!(selected(w).0, 1);
    w.simulate_keystrokes("shift-f6");
    assert_eq!(selected(w).0, 0);
    assert!(selected(w).2);
    pick(w, "pin");
    assert!(w.debug_bounds("pinned-threads").is_none());
}

#[gpui::test]
fn swiping_the_rail_keeps_the_content_card_in_place(cx: &mut TestAppContext) {
    use gpui::{ScrollEvent, TouchPhase, point};
    let (shell, w) = setup(cx);
    let dir = tempfile::tempdir().unwrap();
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![dir.path().to_owned()]));
    w.run_until_parked();
    w.update(|_, app| app.set_reduce_motion(false));
    let original = w.debug_bounds("card").unwrap();
    for (amount, phase) in [(50., TouchPhase::Started), (50., TouchPhase::Moved)] {
        let delta = crate::shell::tests::touchpad(w, amount, 0.);
        w.simulate_event(ScrollEvent {
            position: point(px(80.), px(175.)),
            delta,
            touch_phase: phase,
            ..Default::default()
        });
        assert_eq!(w.debug_bounds("card").unwrap(), original);
    }
    assert_eq!(shell.read_with(w, |s, _| s.active), 0);
}
