//! Moving between threads, tools and projects without the pointer.
use super::{Shell, add_project, click, drag, finish_slide, pick, setup};
use crate::history::{Listing, Record, Visibility};
use globe_engine::thread::Action;
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};

/// A title, and what else is true of its saved thread.
type Saved<'a> = (&'a str, fn(&mut Record));

/// Lists the threads of the first space as if they had been loaded from disk.
fn list(shell: &Entity<Shell>, w: &mut VisualTestContext, records: &[Saved]) {
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let root = s.spaces[0].project.root.clone();
            let records = records
                .iter()
                .map(|(title, change)| {
                    let mut record = Record::new(root.clone());
                    record.title = (*title).into();
                    change(&mut record);
                    record
                })
                .collect();
            let listing = Listing {
                records,
                ..Default::default()
            };
            s.list_threads(0, Ok(listing), window, cx);
        })
    });
    w.run_until_parked();
}

fn selected(shell: &Entity<Shell>, w: &mut VisualTestContext) -> String {
    shell.read_with(w, |s, cx| {
        let space = &s.spaces[s.active];
        let chat = space.threads[space.selected].read(cx);
        chat.summary().title.into_owned()
    })
}

/// The text of whatever field has the focus.
fn focused_text(w: &mut VisualTestContext) -> String {
    w.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
    w.simulate_keystrokes("secondary-a secondary-c");
    w.read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default()
}

fn window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, w) = setup(cx);
    w.update(|window, _| window.activate_window());
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    (shell, w)
}

/// A window on a project folder of its own, with the folder's files.
fn project<'a>(
    cx: &'a mut TestAppContext,
    folder: &std::path::Path,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let (shell, w) = window(cx);
    let folder = folder.to_path_buf();
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![folder]));
    w.run_until_parked();
    finish_slide(w);
    (shell, w)
}

#[gpui::test]
fn keys_step_through_the_sidebar_and_skip_closed_threads(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(
        &shell,
        w,
        &[
            ("alpha", |_| {}),
            ("bravo", |r| r.pinned = true),
            ("charlie", |r| r.settled = true),
            ("echo", |_| {}),
        ],
    );
    // The sidebar shows bravo under Pinned, then alpha and echo.
    assert_eq!(selected(&shell, w), "alpha");
    for title in ["echo", "bravo", "alpha", "echo"] {
        w.simulate_keystrokes("secondary-}");
        assert_eq!(selected(&shell, w), title, "next");
    }
    for title in ["alpha", "bravo", "echo"] {
        w.simulate_keystrokes("secondary-{");
        assert_eq!(selected(&shell, w), title, "previous");
    }
    w.simulate_input("typed after stepping");
    assert_eq!(focused_text(w), "typed after stepping");

    // With unsent text it is a draft, at the top. The empty new thread sits
    // above the list.
    w.simulate_keystrokes("secondary-n secondary-}");
    assert_eq!(selected(&shell, w), "echo");
    w.simulate_keystrokes("secondary-n secondary-{");
    assert_eq!(selected(&shell, w), "alpha");
}

fn next_frame(w: &mut VisualTestContext) {
    w.update(|window, cx| window.simulate_next_frame(cx));
    w.run_until_parked();
}

#[gpui::test]
fn stepping_brings_the_row_into_view(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let titles: Vec<String> = (0..30).map(|i| format!("thread {i}")).collect();
    let keep: fn(&mut Record) = |_| {};
    let records: Vec<_> = titles.iter().map(|title| (title.as_str(), keep)).collect();
    list(&shell, w, &records);
    w.simulate_keystrokes("secondary-{");
    next_frame(w);
    assert_eq!(selected(&shell, w), "thread 29");
    let sidebar = w.debug_bounds("sidebar").unwrap();
    let row = w.debug_bounds("thread-29").expect("the row is built");
    assert!(row.top() >= sidebar.top() && row.bottom() <= sidebar.bottom());

    w.simulate_keystrokes("secondary-}");
    next_frame(w);
    let top = w.debug_bounds("new-thread").unwrap().bottom();
    let row = w.debug_bounds("thread-0").expect("the row is built");
    assert!(row.top() >= top && row.bottom() <= sidebar.bottom());
}

#[gpui::test]
fn keys_move_through_a_group_and_between_its_panes(cx: &mut TestAppContext) {
    let (_, w) = window(cx);
    for draft in ["first", "second"] {
        w.simulate_input(draft);
        click(w, "new-thread");
    }
    w.simulate_input("third");
    // Rows from the top: third, second, first. The group is third then second.
    drag(w, "thread-1", "thread-0");
    assert!(w.debug_bounds("thread-pane-1").is_some());
    assert_eq!(focused_text(w), "second");

    w.simulate_keystrokes("secondary-alt-left");
    assert_eq!(focused_text(w), "third");
    w.simulate_keystrokes("secondary-alt-left");
    assert_eq!(
        focused_text(w),
        "third",
        "the left pane has nothing further left"
    );
    w.simulate_keystrokes("secondary-alt-right");
    assert_eq!(focused_text(w), "second");

    w.simulate_keystrokes("secondary-}");
    assert_eq!(focused_text(w), "first");
    assert!(w.debug_bounds("thread-pane-1").is_none());
    w.simulate_keystrokes("secondary-}");
    assert_eq!(focused_text(w), "third");
    assert!(w.debug_bounds("thread-pane-1").is_some());
}

#[gpui::test]
fn escape_returns_from_files_to_the_prompt_one_step_at_a_time(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("notes.txt"), "tides").unwrap();
    cx.executor().allow_parking();
    let (_, w) = project(cx, folder.path());
    w.simulate_input("half a prompt");

    click(w, "files");
    w.run_until_parked();
    click(w, "explorer-row-0");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer-preview").is_some());
    w.simulate_keystrokes("secondary-f");
    w.run_until_parked();
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(
        w.debug_bounds("explorer-preview").is_some(),
        "closes the search first"
    );
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer-preview").is_none());
    assert!(w.debug_bounds("explorer-search").is_some(), "then the file");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer").is_none());
    assert_eq!(focused_text(w), "half a prompt");
}

#[gpui::test]
fn escape_leaves_run_without_losing_what_was_typed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let (_, w) = project(cx, folder.path());
    w.simulate_input("half a prompt");
    pick(w, "run");
    w.run_until_parked();
    w.simulate_input("cargo test");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("run-panel").is_none());
    assert_eq!(focused_text(w), "half a prompt");

    pick(w, "run");
    w.run_until_parked();
    assert_eq!(focused_text(w), "cargo test");

    // Beside the chat, Escape returns to the prompt and keeps the split.
    click(w, "tool-split");
    w.run_until_parked();
    click(w, "run-setup-input");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("run-panel").is_some());
    assert_eq!(focused_text(w), "half a prompt");
}

#[gpui::test]
fn the_lines_under_two_headers_meet_in_a_split(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let (_, w) = project(cx, folder.path());
    pick(w, "run");
    w.run_until_parked();
    click(w, "tool-split");
    w.run_until_parked();
    let [chat, tool] = ["thread-bar", "tool-bar"].map(|bar| w.debug_bounds(bar).unwrap());
    assert!(chat.right() <= tool.left());
    assert_eq!(chat.top(), tool.top());
    assert_eq!(chat.bottom(), tool.bottom());
}

#[gpui::test]
fn escape_leaves_the_project_graph(cx: &mut TestAppContext) {
    let (_, w) = window(cx);
    w.simulate_input("half a prompt");
    click(w, "graph-toggle");
    assert!(w.debug_bounds("back").is_some());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("back").is_none());
    assert_eq!(focused_text(w), "half a prompt");
}

#[gpui::test]
fn escape_stays_with_the_terminal(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let (_, w) = project(cx, folder.path());
    click(w, "terminal");
    w.run_until_parked();
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("composer").is_none());
    assert!(w.debug_bounds("tool-back").is_some());
}

/// Whether the command bar offers `title`, which it then runs.
fn command(w: &mut VisualTestContext, title: &str) -> bool {
    w.simulate_keystrokes("secondary-k");
    w.simulate_input(title);
    w.run_until_parked();
    let offered = w.debug_bounds("palette-empty").is_none();
    w.simulate_keystrokes(if offered { "enter" } else { "escape" });
    w.run_until_parked();
    offered
}

fn toggle_thread_groups(w: &mut VisualTestContext) {
    w.simulate_keystrokes("secondary-,");
    click(w, "chat-settings");
    click(w, "thread-groups");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
}

#[gpui::test]
fn thread_topics_can_be_hidden_without_forgetting_memberships(cx: &mut TestAppContext) {
    use crate::spaces::Settings;
    let profile = tempfile::tempdir().unwrap();
    let file = profile.path().join("spaces.json");
    let (shell, w) = super::first_run::open(cx, profile.path(), "Atlas");
    assert!(!command(w, "Create topic"));
    toggle_thread_groups(w);
    assert!(Settings::load(&file).unwrap().thread_groups_enabled);
    drop(shell);
    w.update(|window, _| window.remove_window());
    w.run_until_parked();

    let (shell, w) = super::first_run::launch(cx, file.clone());
    w.simulate_input("First draft");
    assert!(command(w, "Create topic"));
    w.simulate_input("Release notes");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let chat = super::safety::selected(&shell, w);
    let group = chat.read_with(w, |chat, _| chat.summary().group.unwrap());
    assert!(w.debug_bounds("thread-topic-0-0").is_some());

    toggle_thread_groups(w);
    assert!(!Settings::load(&file).unwrap().thread_groups_enabled);
    assert!(w.debug_bounds("thread-topic-0-0").is_none());
    assert!(!command(w, "Release notes"));
    assert!(!command(w, "Leave topic"));
    click(w, "thread-name");
    w.run_until_parked();
    assert!(w.debug_bounds("rename").is_some());
    assert!(w.debug_bounds("thread-topic").is_none());
    w.simulate_keystrokes("escape");
    w.run_until_parked();

    toggle_thread_groups(w);
    assert_eq!(chat.read_with(w, |c, _| c.summary().group), Some(group));
    assert!(w.debug_bounds("thread-topic-0-0").is_some());
    assert!(command(w, "Leave topic"));
    assert!(w.debug_bounds("undo-bar").is_some());
    toggle_thread_groups(w);
    assert!(w.debug_bounds("undo-bar").is_none());
    toggle_thread_groups(w);
    assert!(w.debug_bounds("undo-bar").is_none());
    assert!(chat.read_with(w, |c, _| c.summary().group.is_none()));
}

#[gpui::test]
fn thread_topics_keep_split_panes_and_drafts_intact(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    toggle_thread_groups(w);
    w.simulate_input("first draft");
    pick(w, "thread-topic");
    w.run_until_parked();
    w.simulate_keystrokes("enter");
    assert!(w.debug_bounds("create-topic").is_some());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert_eq!(focused_text(w), "first draft");
    assert!(command(w, "Create topic"));
    w.simulate_input("  Checkout fixes  ");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let topic = |w: &VisualTestContext| {
        super::safety::selected(&shell, w).read_with(w, |chat, _| chat.summary().group)
    };
    let original = topic(w).expect("created a topic");
    assert_eq!(original.name, "Checkout fixes");
    assert!(w.debug_bounds("thread-topic-0-0").is_some());
    assert_eq!(focused_text(w), "first draft");

    click(w, "new-thread");
    w.simulate_input("second draft");
    assert!(topic(w).is_none());
    assert!(command(w, "Add to topic"));
    w.simulate_input("Checkout fixes");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(topic(w).as_ref(), Some(&original));
    assert!(w.debug_bounds("split-right").is_none());
    assert_eq!(focused_text(w), "second draft");

    drag(w, "thread-1", "thread-0");
    assert_eq!(focused_text(w), "first draft");
    assert!(command(w, "Show topic"));
    w.simulate_input("second draft");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(focused_text(w), "second draft");
    assert!(command(w, "Leave topic"));
    assert!(topic(w).is_none());
    assert!(w.debug_bounds("thread-topic-0-1").is_some());
    assert!(w.debug_bounds("split-right").is_some());
    click(w, "undo");
    assert_eq!(topic(w).as_ref(), Some(&original));
    click(w, "close-split");
    assert_eq!(focused_text(w), "second draft");
    click(w, "thread-1");
    assert_eq!(focused_text(w), "first draft");
}

#[gpui::test]
fn thread_topics_snooze_together_and_wake_from_the_topic_menu(cx: &mut TestAppContext) {
    use globe_core::thread_group::ThreadGroup;
    let (shell, w) = window(cx);
    toggle_thread_groups(w);
    let member = |record: &mut Record| {
        record.group = Some(ThreadGroup {
            id: "release".into(),
            name: "Release".into(),
            icon: None,
        });
        record.draft = "Keep this draft".into();
    };
    list(
        &shell,
        w,
        &[("Notes", member), ("Checklist", member), ("Other", |_| {})],
    );
    let chats = shell.read_with(w, |s, _| s.spaces[0].threads.clone());
    let visibility = |i: usize, w: &VisualTestContext| {
        chats[i].read_with(w, |chat, _| chat.summary().visibility)
    };
    assert!(command(w, "Snooze topic for 1 hour"));
    assert!(matches!(
        visibility(0, w),
        Visibility::Snoozed { until_ms: Some(_) }
    ));
    assert_eq!(visibility(0, w), visibility(1, w));
    assert_eq!(visibility(2, w), Visibility::Visible);
    assert_eq!(selected(&shell, w), "Other");
    assert!(command(w, "Checklist"));
    pick(w, "thread-topic");
    w.run_until_parked();
    w.simulate_input("Wake topic");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(visibility(0, w), Visibility::Visible);
    assert_eq!(visibility(1, w), Visibility::Visible);
    assert_eq!(focused_text(w), "Keep this draft");
    assert!(w.debug_bounds("snoozed").is_none());
}

#[gpui::test]
fn thread_topics_check_the_source_on_join_and_the_target_on_undo(cx: &mut TestAppContext) {
    use globe_core::thread_group::{GroupIcon, ThreadGroup};
    let (shell, w) = window(cx);
    toggle_thread_groups(w);
    list(
        &shell,
        w,
        &[
            ("Shipping", |_| {}),
            ("Website", |record| {
                record.group = Some(ThreadGroup {
                    id: "design".into(),
                    name: "Design review".into(),
                    icon: None,
                });
            }),
        ],
    );
    let chat = super::safety::selected(&shell, w);
    let thread = shell.read_with(w, |s, cx| s.engine.thread(chat.read(cx).id()).unwrap());
    let source = shell.read_with(w, |s, cx| {
        s.engine
            .thread(s.spaces[0].threads[1].read(cx).id())
            .unwrap()
    });
    pick(w, "thread-topic");
    w.run_until_parked();
    w.simulate_input("Design review");
    let old = source.read(|thread| thread.record().group.clone().unwrap());
    let updated = ThreadGroup {
        icon: Some(GroupIcon::Emoji {
            emoji: "🎨".into()
        }),
        ..old.clone()
    };
    source
        .desk(Action::SetGroup {
            expected: Some(old),
            group: Some(updated.clone()),
        })
        .unwrap();
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let membership = |w: &VisualTestContext| chat.read_with(w, |chat, _| chat.summary().group);
    assert!(membership(w).is_none());
    pick(w, "thread-topic");
    w.run_until_parked();
    w.simulate_input("Design review");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(membership(w).as_deref(), Some(&updated));
    assert!(command(w, "Leave topic"));
    let other = ThreadGroup {
        id: "launch".into(),
        name: "Launch".into(),
        icon: None,
    };
    thread
        .desk(Action::SetGroup {
            expected: None,
            group: Some(other.clone()),
        })
        .unwrap();
    w.run_until_parked();
    click(w, "undo");
    assert_eq!(membership(w).as_deref(), Some(&other));
}

#[gpui::test]
fn snooze_wake_archive_and_unarchive_keep_the_draft_and_keyboard_focus(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_input("Juniper notebook");
    let original = shell.read_with(w, |s, _| s.spaces[0].threads[0].clone());
    let visibility =
        |w: &VisualTestContext| original.read_with(w, |chat, _| chat.summary().visibility);
    pick(w, "snooze-hour");
    w.run_until_parked();
    assert!(matches!(
        visibility(w),
        Visibility::Snoozed { until_ms: Some(_) }
    ));
    assert_eq!(selected(&shell, w), "New thread");
    assert!(w.debug_bounds("snoozed").is_some());
    assert!(w.debug_bounds("thread-1").is_none());
    click(w, "undo");
    assert_eq!(focused_text(w), "Juniper notebook");
    assert_eq!(visibility(w), Visibility::Visible);

    assert!(command(w, "Snooze indefinitely"));
    assert_eq!(visibility(w), Visibility::Snoozed { until_ms: None });
    assert!(command(w, "Juniper notebook"));
    assert!(w.debug_bounds("thread-0").is_some());
    assert!(command(w, "Wake thread"));
    assert!(w.debug_bounds("snoozed").is_none());
    assert_eq!(visibility(w), Visibility::Visible);
    assert!(command(w, "Archive thread"));
    assert_eq!(visibility(w), Visibility::Archived);
    assert_eq!(selected(&shell, w), "New thread");
    assert!(!command(w, "Juniper notebook"));
    assert!(command(w, "Archive"));
    assert!(w.debug_bounds("archive-search").is_some());
    w.simulate_input("absent");
    w.run_until_parked();
    assert!(w.debug_bounds("archive-empty").is_some());
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("juniper");
    w.run_until_parked();
    assert!(w.debug_bounds("archive-row-0").is_some());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("archive-search").is_none());
    assert_eq!(visibility(w), Visibility::Visible);
    assert_eq!(focused_text(w), "Juniper notebook");
}

#[gpui::test]
fn the_command_bar_offers_what_the_thread_header_does(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let (shell, w) = project(cx, folder.path());
    let facts = |shell: &Entity<Shell>, w: &mut VisualTestContext| {
        shell.read_with(w, |s, cx| {
            let space = &s.spaces[s.active];
            let chat = space.threads[space.selected].read(cx).summary();
            (chat.pinned, chat.settled)
        })
    };
    // An empty new thread has nothing to pin or settle, and no tool to leave.
    for title in ["Pin thread", "Settle thread", "Back to chat"] {
        assert!(!command(w, title), "{title}");
    }

    w.simulate_input("half a prompt");
    assert!(command(w, "Pin thread"));
    assert_eq!(facts(&shell, w), (true, false));
    assert!(command(w, "Unpin thread"));
    assert_eq!(facts(&shell, w), (false, false));

    click(w, "files");
    w.run_until_parked();
    assert!(command(w, "Back to chat"));
    assert!(w.debug_bounds("explorer").is_none());
    assert_eq!(focused_text(w), "half a prompt");

    click(w, "graph-toggle");
    assert!(command(w, "Back to chat"));
    assert!(w.debug_bounds("back").is_none());

    // The name field is in the header, which a tool covers.
    click(w, "files");
    w.run_until_parked();
    assert!(command(w, "Rename thread"));
    w.simulate_input("Tides");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(selected(&shell, w), "Tides");

    click(w, "files");
    w.run_until_parked();
    assert!(command(w, "Choose model"));
    assert!(w.debug_bounds("model-picker").is_some());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert_eq!(focused_text(w), "half a prompt");

    assert!(command(w, "Settle thread"));
    assert_eq!(selected(&shell, w), "New thread");
    assert!(command(w, "Tides"));
    assert_eq!(facts(&shell, w), (false, true));
    assert!(command(w, "Reopen thread"));
    assert_eq!(facts(&shell, w), (false, false));
    assert_eq!(focused_text(w), "half a prompt");
}

#[gpui::test]
fn rename_starts_from_the_name_the_sidebar_shows(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_input("Investigate flaky tests");
    pick(w, "rename");
    assert_eq!(focused_text(w), "Investigate flaky tests");
    // Saved unchanged, a draft still goes by its own first words.
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("Profile the build");
    assert_eq!(selected(&shell, w), "Profile the build");
}

#[gpui::test]
fn enter_opens_the_folder_picker_when_nothing_is_selected(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.placeholder = true;
            s.welcome_step(super::super::welcome::Step::Accounts, window, cx);
        })
    });
    w.run_until_parked();
    w.simulate_keystrokes("enter");
    assert!(!w.did_prompt_for_paths());
    w.simulate_keystrokes("enter");
    assert!(w.did_prompt_for_paths());
}

#[gpui::test]
fn escape_on_a_button_leads_to_the_composer_and_not_to_a_tool_beside_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let (_, w) = project(cx, folder.path());
    w.simulate_resize(size(px(1300.), px(800.)));
    w.run_until_parked();
    click(w, "terminal");
    w.run_until_parked();
    click(w, "tool-split");
    w.run_until_parked();
    click(w, "composer");
    w.simulate_input("for the ");
    w.simulate_keystrokes("shift-tab escape");
    w.run_until_parked();
    w.simulate_input("agent");
    assert_eq!(focused_text(w), "for the agent");
}

#[gpui::test]
fn another_space_keeps_its_own_thread(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_input("first space");
    add_project(w);
    w.simulate_keystrokes("secondary-}");
    w.run_until_parked();
    assert_eq!(shell.read_with(w, |s, _| s.active), 1, "stays in its space");
}

#[gpui::test]
fn tab_stays_in_the_command_bar_and_in_the_list_of_spaces(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_input("not ready");
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("new");
    w.simulate_keystrokes("tab shift-tab tab");
    w.simulate_input(" thread");
    assert_eq!(focused_text(w), "new thread");
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("palette").is_none());

    click(w, "space-menu");
    w.simulate_keystrokes("tab");
    w.simulate_input("zz");
    assert_eq!(focused_text(w), "zz");
    w.simulate_keystrokes("escape");
    assert_eq!(focused_text(w), "not ready");
    let chat = shell.read_with(w, |s, _| s.spaces[0].threads[0].clone());
    assert!(chat.read_with(w, |chat, _| chat.turns().is_empty()));
}

#[gpui::test]
fn the_pane_with_the_keyboard_stays_in_view_when_the_window_narrows(cx: &mut TestAppContext) {
    let (_, w) = window(cx);
    w.simulate_input("left");
    w.simulate_keystrokes("secondary-n");
    w.simulate_input("right");
    drag(w, "thread-1", "thread-0");
    let right = w.debug_bounds("thread-pane-1").unwrap();
    w.simulate_click(right.center(), gpui::Modifiers::default());
    let typed = focused_text(w);
    w.simulate_resize(size(px(683.), px(700.)));
    w.run_until_parked();
    let card = w.debug_bounds("card").unwrap();
    let pane = w.debug_bounds("thread-pane-1").unwrap();
    assert!(pane.right() <= card.right() + px(1.), "{pane:?} {card:?}");
    assert_eq!(focused_text(w), typed);
    // The smallest window has less room than a pane likes to have.
    w.simulate_resize(size(px(640.), px(480.)));
    w.run_until_parked();
    let card = w.debug_bounds("card").unwrap();
    let pane = w.debug_bounds("thread-pane-1").unwrap();
    assert!(pane.size.width <= card.size.width, "{pane:?} {card:?}");
}

#[gpui::test]
fn external_worktree_opens_locally_after_review_and_keeps_its_files_and_trust_on_reopen(
    cx: &mut TestAppContext,
) {
    use crate::chat::tests::worktrees::{git, project};
    use globe_engine::thread::WorkspaceChoice;
    use std::fs;

    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let checkout = root.with_file_name("separate checkout");
    git(
        &root,
        &["worktree", "add", checkout.to_str().unwrap(), "alternative"],
    );
    fs::write(checkout.join("module"), "draft edit").unwrap();
    fs::write(checkout.join("CLAUDE.md"), "Use tabs").unwrap();
    fs::write(checkout.join("t3.json"), r#"{"defaultThreadEnvMode":"worktree","scripts":[{"name":"Setup","command":"touch ran","runOnWorktreeCreate":true}]}"#).unwrap();
    let before = git(&root, &["worktree", "list", "--porcelain", "-z"]);
    let (shell, w) = super::first_run::open(cx, temp.path(), "sample project");
    w.update(|window, cx| {
        window.activate_window();
        cx.set_reduce_motion(true);
    });
    w.run_until_parked();
    crate::chat::tests::wait_for(w, "Git project", |w| {
        w.debug_bounds("workspace-local").is_some()
    });
    let active = |w: &VisualTestContext| {
        shell.read_with(w, |s, _| {
            (s.spaces.len(), s.spaces[s.active].project.root.clone())
        })
    };
    let choose = |w: &mut VisualTestContext| {
        click(w, "space-menu");
        click(w, "open-worktree");
        w.run_until_parked();
        w.simulate_input("alternative");
        w.simulate_keystrokes("enter");
        w.run_until_parked();
        assert!(w.has_pending_prompt());
    };
    choose(w);
    w.simulate_prompt_answer("Cancel");
    w.run_until_parked();
    assert_eq!(active(w), (1, root.clone()));

    assert!(command(w, "Open existing worktree"));
    click(w, "palette-entry-0");
    assert!(w.has_pending_prompt());
    w.simulate_prompt_answer("Open project");
    w.run_until_parked();
    assert_eq!(active(w), (2, checkout.clone()));
    shell.read_with(w, |s, cx| {
        let space = &s.spaces[s.active];
        let thread = s
            .engine
            .thread(space.threads[space.selected].read(cx).id())
            .unwrap();
        thread.read(|t| {
            assert_eq!(t.workspace_choice(), WorkspaceChoice::Project);
            assert_eq!(t.working_directory(), checkout);
            assert!(t.record().worktree().is_none());
            assert_eq!(t.instructions(), None);
        });
    });
    crate::chat::tests::wait_for(w, "separate instruction review", |w| {
        w.debug_bounds("instructions-no").is_some()
    });
    click(w, "instructions-no");
    w.run_until_parked();
    click(w, "settings");
    click(w, "spaces");
    click(w, "remove");
    click(w, "done");
    w.run_until_parked();
    assert_eq!(active(w), (1, root.clone()));
    assert_eq!(
        fs::read_to_string(checkout.join("module")).unwrap(),
        "draft edit"
    );
    choose(w);
    w.simulate_prompt_answer("Open project");
    w.run_until_parked();
    assert_eq!(active(w), (2, checkout.clone()));
    shell.read_with(w, |s, _| {
        assert_eq!(s.spaces[s.active].project.instructions, Some(false));
        assert_eq!(s.spaces[0].project.instructions, None);
    });
    assert_eq!(
        git(&root, &["worktree", "list", "--porcelain", "-z"]),
        before
    );
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
    assert_eq!(
        fs::read_to_string(checkout.join("module")).unwrap(),
        "draft edit"
    );
    assert!(!checkout.join("ran").exists());
}

#[gpui::test]
fn external_worktree_review_rejects_a_replaced_folder(cx: &mut TestAppContext) {
    use crate::chat::tests::worktrees::{git, project};
    use std::fs;

    let temp = tempfile::tempdir().unwrap();
    let root = project(temp.path());
    let checkout = root.with_file_name("linked");
    git(
        &root,
        &["worktree", "add", "--detach", checkout.to_str().unwrap()],
    );
    let (shell, w) = super::first_run::open(cx, temp.path(), "sample project");
    w.update(|window, _| window.activate_window());
    w.run_until_parked();
    crate::chat::tests::wait_for(w, "Git project", |w| {
        w.debug_bounds("workspace-local").is_some()
    });
    assert!(command(w, "Open existing worktree"));
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.has_pending_prompt());
    let moved = root.with_file_name("moved");
    fs::rename(&checkout, &moved).unwrap();
    fs::create_dir(&checkout).unwrap();
    fs::copy(moved.join(".git"), checkout.join(".git")).unwrap();
    w.simulate_prompt_answer("Open project");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        assert_eq!(s.spaces.len(), 1);
        assert_eq!(s.spaces[s.active].project.root, root);
        assert!(s.error.is_some());
    });
    assert!(moved.join("module").is_file());
    assert!(checkout.join(".git").is_file());
}

#[gpui::test]
fn the_command_bar_lists_the_open_project_first(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let (shell, w) = window(cx);
    list(&shell, w, &[("login page", |_| {})]);
    let folder = folder.path().to_path_buf();
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![folder]));
    w.run_until_parked();
    finish_slide(w);
    w.simulate_input("login form");
    w.run_until_parked();
    assert_eq!(shell.read_with(w, |s, _| s.active), 1);
    assert!(command(w, "login"));
    assert_eq!(shell.read_with(w, |s, _| s.active), 1);
    assert_eq!(selected(&shell, w), "login form");
}

#[gpui::test]
fn no_tooltip_lies_over_the_menu_of_a_thread(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(&shell, w, &[("one", |_| {}), ("two", |_| {})]);
    let row = w.debug_bounds("thread-1").unwrap().center();
    let rest = |w: &mut VisualTestContext| {
        w.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        w.run_until_parked();
        w.debug_bounds("tip").is_some()
    };
    w.simulate_mouse_move(row, None, gpui::Modifiers::default());
    assert!(rest(w));
    // The handoff control can occupy the top of the conversation. Move to
    // the empty window inset so the test never opens a second tooltip.
    w.simulate_mouse_move(
        gpui::point(px(1319.), px(839.)),
        None,
        gpui::Modifiers::default(),
    );
    assert!(!rest(w));
    w.simulate_mouse_move(row, None, gpui::Modifiers::default());
    w.simulate_mouse_down(row, gpui::MouseButton::Right, gpui::Modifiers::default());
    assert!(w.debug_bounds("thread-menu").is_some());
    assert!(!rest(w));
}

/// Whoever lets several agents work brings in one after the other.
#[gpui::test]
fn finished_work_is_to_review_until_the_project_has_it(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(
        &shell,
        w,
        &[("Footer", |_| {}), ("Prices", |_| {}), ("Logo", |_| {})],
    );
    let lacks = |title: &str, files: usize, w: &mut VisualTestContext| {
        let thread = shell.read_with(w, |s, cx| {
            let mut threads = s.spaces[0].threads.iter().map(|chat| chat.read(cx));
            let chat = threads.find(|chat| chat.summary().title == title);
            s.engine.thread(chat.unwrap().id()).unwrap()
        });
        thread.desk(Action::NoteOutside(files)).unwrap();
        w.run_until_parked();
    };
    assert!(w.debug_bounds("review-threads").is_none());
    lacks("Footer", 2, w);
    lacks("Logo", 1, w);
    let top = |id, w: &mut VisualTestContext| w.debug_bounds(id).unwrap().top();
    assert!(top("review-threads", w) < top("other-threads", w));

    // Nothing asks and nothing is news, so the key goes through these.
    let next = |w: &mut VisualTestContext| {
        w.simulate_keystrokes("secondary-alt-a");
        w.run_until_parked();
        selected(&shell, w)
    };
    let first = next(w);
    let second = next(w);
    let mut both = [first.clone(), second];
    both.sort();
    assert_eq!(both, ["Footer", "Logo"]);
    assert_eq!(next(w), first);

    lacks("Footer", 0, w);
    assert_eq!(next(w), "Logo");
    lacks("Logo", 0, w);
    assert!(w.debug_bounds("review-threads").is_none());
}

#[gpui::test]
fn composer_shortcuts_and_the_palette_target_the_open_checkout(cx: &mut TestAppContext) {
    use globe_core::runtime::{InteractionMode, Permissions};
    use globe_engine::thread::WorkspaceChoice;
    use std::process::Command;

    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "user.name=Globe Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "core.hooksPath=/dev/null"
                ])
                .args(args)
                .current_dir(&folder)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "First"]);
    cx.executor().allow_parking();
    let (shell, w) = project(cx, &folder);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while w.debug_bounds("workspace-local").is_none() {
        assert!(std::time::Instant::now() < deadline, "workspace control");
        std::thread::sleep(std::time::Duration::from_millis(10));
        w.run_until_parked();
    }
    let selected = |w: &VisualTestContext| {
        shell.read_with(w, |s, cx| {
            let space = &s.spaces[s.active];
            let chat = space.threads[space.selected].read(cx);
            s.engine.thread(chat.id()).unwrap().read(|t| {
                let r = t.record();
                assert_eq!(r.project, folder);
                (t.workspace_choice(), r.interaction, r.permissions)
            })
        })
    };
    assert_eq!(selected(w).0, WorkspaceChoice::NewWorktree);
    w.simulate_keystrokes("secondary-shift-x");
    w.run_until_parked();
    assert_eq!(selected(w).0, WorkspaceChoice::Project);
    w.simulate_keystrokes("secondary-shift-m");
    w.run_until_parked();
    assert!(w.debug_bounds("model-picker").is_some());
    w.simulate_keystrokes("escape secondary-shift-a");
    w.run_until_parked();
    click(w, "permissions-edits");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-shift-p");
    w.run_until_parked();
    assert_eq!(
        selected(w),
        (
            WorkspaceChoice::Project,
            InteractionMode::Plan,
            Permissions::Edits
        )
    );
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Switch between local and new worktree");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(
        selected(w),
        (
            WorkspaceChoice::NewWorktree,
            InteractionMode::Plan,
            Permissions::Edits
        )
    );
    assert!(w.debug_bounds("thread-details").is_some());
    click(w, "toggle-details");
    w.run_until_parked();
    assert!(w.debug_bounds("thread-details").is_none());
    w.simulate_resize(size(px(710.), px(480.)));
    w.run_until_parked();
    click(w, "toggle-details");
    w.run_until_parked();
    let panel = w.debug_bounds("thread-details").unwrap();
    assert!(panel.right() <= px(710.) && panel.bottom() <= px(480.));
    click(w, "toggle-details");
    w.run_until_parked();
    assert!(w.debug_bounds("thread-details").is_none());
}

#[gpui::test]
fn back_and_forward_follow_pages_without_rewriting_a_draft(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(
        &shell,
        w,
        &[("first", |_| {}), ("second", |_| {}), ("third", |_| {})],
    );
    w.simulate_input("keep");
    w.simulate_keystrokes("secondary-}");
    assert_eq!(selected(&shell, w), "second");
    w.dispatch_action(super::super::OpenSettings);
    w.run_until_parked();
    assert!(shell.read_with(w, |s, _| s.panel.is_some()));
    w.simulate_keystrokes("secondary-[");
    assert!(shell.read_with(w, |s, _| s.panel.is_none()));
    assert_eq!(selected(&shell, w), "second");
    w.simulate_keystrokes("secondary-[");
    assert_eq!(selected(&shell, w), "first");
    assert_eq!(focused_text(w), "keep");
    w.simulate_keystrokes("secondary-]");
    assert_eq!(selected(&shell, w), "second");
    w.simulate_keystrokes("secondary-} secondary-]");
    assert_eq!(selected(&shell, w), "third");
    assert!(shell.read_with(w, |s, _| s.panel.is_none()));
}

#[gpui::test]
fn numbered_shortcuts_follow_visible_threads_in_sidebar_order(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(
        &shell,
        w,
        &[
            ("a", |_| {}),
            ("b", |r| r.pinned = true),
            ("c", |r| r.settled = true),
            ("d", |_| {}),
        ],
    );
    for (key, title) in [
        ("secondary-1", "b"),
        ("secondary-3", "d"),
        ("secondary-9", "d"),
        ("secondary-2", "a"),
    ] {
        w.simulate_keystrokes(key);
        assert_eq!(selected(&shell, w), title, "{key}");
    }
}

#[gpui::test]
fn recent_threads_keep_a_fixed_order_until_control_is_released(cx: &mut TestAppContext) {
    use crate::shell::navigation::{NextRecent, PreviousRecent};
    let (shell, w) = window(cx);
    list(
        &shell,
        w,
        &[("first", |_| {}), ("second", |_| {}), ("third", |_| {})],
    );
    w.simulate_keystrokes("ctrl-tab ctrl-tab");
    assert_eq!(selected(&shell, w), "third");
    w.simulate_modifiers_change(gpui::Modifiers::control());
    w.dispatch_action(NextRecent);
    w.dispatch_action(NextRecent);
    assert_eq!(selected(&shell, w), "third");
    w.simulate_modifiers_change(gpui::Modifiers::none());
    w.run_until_parked();
    assert_eq!(selected(&shell, w), "first");
    w.simulate_modifiers_change(gpui::Modifiers::control());
    w.dispatch_action(PreviousRecent);
    w.simulate_keystrokes("escape");
    w.simulate_modifiers_change(gpui::Modifiers::none());
    w.run_until_parked();
    assert_eq!(selected(&shell, w), "first");
    w.dispatch_action(NextRecent);
    w.run_until_parked();
    assert_eq!(selected(&shell, w), "third");
}
