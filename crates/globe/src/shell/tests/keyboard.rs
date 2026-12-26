//! Moving between threads, tools and projects without the pointer.
use super::{Shell, add_project, click, drag, finish_slide, pick, setup};
use crate::history::{Listing, Record};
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
    w.simulate_mouse_move(
        gpui::point(px(900.), px(300.)),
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
        w.simulate_keystrokes("secondary-shift-a");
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
