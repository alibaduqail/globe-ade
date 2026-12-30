use super::{Attachment, read_event};
use crate::shell::tests::{click, setup};
use gpui::TestAppContext;
mod side_chat;

#[gpui::test]
fn github_link_routing_can_be_disabled_and_restored(cx: &mut TestAppContext) {
    use crate::spaces::Settings;
    let (shell, w) = setup(cx);
    let profile = tempfile::tempdir().unwrap();
    let file = profile.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    w.simulate_resize(gpui::size(gpui::px(1160.), gpui::px(850.)));
    w.simulate_keystrokes("secondary-,");
    click(w, "github-settings");
    for on in [false, true] {
        click(w, "github-pull-links");
        assert_eq!(
            Settings::load(&file)
                .unwrap()
                .pull_request_links_open_in_app,
            on
        );
    }
}

#[gpui::test]
fn desktop_pull_links_require_one_matching_project_and_the_setting(cx: &mut TestAppContext) {
    use crate::chat::tests::{
        wait_for,
        worktrees::{git, project},
    };

    cx.executor().allow_parking();
    let profile = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let root = project(profile.path());
    let second = project(other.path());
    let origin = [
        "remote",
        "add",
        "origin",
        "git@github.com:Example/Atlas.git",
    ];
    git(&root, &origin);
    let (shell, w) = setup(cx);
    let (commands, requests) = async_channel::bounded(4);
    let (queries, pulls) = async_channel::bounded(1);
    w.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(840.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        cx.set_global(crate::github::TestPull(queries));
        shell.update(cx, |s, cx| {
            s.use_storage(profile.path().join("support"), window, cx);
            s.browser.commands = Some(commands);
            s.open_folders(vec![root.clone(), second.clone()], window, cx);
        });
    });
    wait_for(w, "Git project", |w| {
        w.debug_bounds("workspace-local").is_some()
    });
    w.simulate_input("Unsent note");
    let original = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    let open = |url: &str, enabled, w: &mut gpui::VisualTestContext| {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let chat = s.open_now().upgrade().unwrap();
                s.browser
                    .window_changed(chat.read(cx).id().to_owned(), true);
                s.pull_request_links_open_in_app = enabled;
                s.open_browser_urls(vec![url.to_owned()], window, cx);
            })
        });
        w.run_until_parked();
    };
    let assert_browser = |url: &str| {
        let request = serde_json::to_value(requests.try_recv().unwrap()).unwrap();
        assert_eq!(request["urls"], serde_json::json!([url]));
        assert!(pulls.is_empty());
    };
    let link = "https://github.com/example/atlas/pull/17/files#diff";
    let unknown = "https://github.com/example/other/pull/17";
    open(link, false, w);
    assert_browser(link);
    open(unknown, true, w);
    assert_browser(unknown);
    git(&second, &origin);
    open(link, true, w);
    assert_browser(link);
    git(&second, &["remote", "remove", "origin"]);
    open(link, true, w);
    let (workspace, repo, number) = pulls.try_recv().expect("open GitHub review");
    assert_eq!(workspace.path(), root);
    assert_eq!((repo, number), ("example/atlas".into(), 17));
    assert!(w.debug_bounds("github-panel").is_some());
    assert_eq!(
        shell.read_with(w, |s, _| s.spaces[s.active].project.root.clone()),
        root
    );
    assert_eq!(
        original.read_with(w, |chat, cx| chat.stash_draft(cx).unwrap().text),
        "Unsent note"
    );
    assert!(requests.is_empty());
}

#[gpui::test]
fn desktop_links_only_reuse_the_active_threads_open_preview(cx: &mut TestAppContext) {
    use crate::shell::{Shell, tests::first_run::launch};

    let profile = tempfile::tempdir().unwrap();
    let data = profile.path().canonicalize().unwrap();
    cx.update(crate::initialize);
    let (shell, w) = launch(cx, data.join("spaces.json"));
    let (commands, requests) = async_channel::bounded(2);
    shell.update(w, |s, _| s.browser.commands = Some(commands.clone()));
    let open = |w: &mut gpui::VisualTestContext, urls| {
        w.update(|window, cx| shell.update(cx, |s, cx| s.open_browser_urls(urls, window, cx)));
        w.run_until_parked();
    };
    let current =
        |w: &gpui::VisualTestContext| shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    let request = || serde_json::to_value(requests.try_recv().unwrap()).unwrap();

    assert!(!Shell::accepts_browser_url("file:///etc/hosts"));
    assert!(Shell::accepts_browser_url("https://example.test/first"));
    open(
        w,
        vec!["file:///etc/hosts".into(), "javascript:alert(1)".into()],
    );
    assert!(requests.try_recv().is_err());
    assert!(!data.join("scratch").exists());

    open(
        w,
        (0..9)
            .map(|i| format!("https://example.test/{i}"))
            .collect(),
    );
    let scratch = current(w);
    let id = scratch.read_with(w, |chat, cx| {
        assert!(chat.working_directory().starts_with(data.join("scratch")));
        assert!(!chat.summary().at_work);
        assert!(chat.stash_draft(cx).unwrap().text.is_empty());
        chat.id().to_owned()
    });
    let first = request();
    assert_eq!(first["kind"], "external");
    assert_eq!(first["thread"], id);
    assert_eq!(first["maximize"], true);
    assert_eq!(first["urls"].as_array().unwrap().len(), 8);
    assert_eq!(first["urls"][7], "https://example.test/7");
    assert!(first.get("approval").is_none());
    assert!(requests.try_recv().is_err());

    w.simulate_input("Unsent note");
    shell.update(w, |s, _| s.browser.window_changed(id.clone(), true));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_prompt_link("globe://new?prompt=Review", window, cx);
        })
    });
    open(
        w,
        vec![
            "https://example.test/page".into(),
            "file://localhost/a%20b.htm".into(),
            "file:///bad.txt".into(),
        ],
    );
    assert!(requests.try_recv().is_err());
    click(w, "prompt-cancel");
    w.run_until_parked();
    let reused = request();
    assert_eq!(reused["thread"], id);
    assert_eq!(reused["maximize"], false);
    #[cfg(target_os = "macos")]
    assert_eq!(
        reused["urls"],
        serde_json::json!(["https://example.test/page", "file:///a%20b.htm"])
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        reused["urls"],
        serde_json::json!(["https://example.test/page"])
    );
    assert_eq!(current(w), scratch);

    shell.update(w, |s, _| {
        s.browser.window_changed("another thread".into(), true);
        s.browser.window_changed(id, false);
    });
    open(w, vec!["http://localhost:1234/".into()]);
    let next = current(w);
    assert_ne!(next, scratch);
    assert_eq!(request()["maximize"], true);
    scratch.read_with(w, |chat, cx| {
        assert_eq!(chat.stash_draft(cx).unwrap().text, "Unsent note")
    });

    shell.update(w, |s, cx| {
        s.browser
            .window_changed(next.read(cx).id().to_owned(), true);
        s.browser.disconnected("The browser closed.");
        s.browser.commands = Some(commands);
    });
    open(w, vec!["https://example.test/after-restart".into()]);
    assert_ne!(current(w), next);
    assert_eq!(request()["maximize"], true);
}

#[test]
fn the_pipe_never_accepts_a_file_path_or_allocates_an_unbounded_picture() {
    for header in [
        r#"{"kind":"window","thread":"","open":true}"#,
        r#"{"kind":"window","thread":"one","open":true,"length":3}"#,
        r#"{"kind":"attach","thread":"one","text":"some text","length":0,"file":"~/secret"}"#,
        r#"{"kind":"attach","thread":"one","text":"","length":0}"#,
        r#"{"kind":"attach","thread":"one","text":"some text","length":2147483647}"#,
        r#"{"kind":"attach","thread":"one","text":"some text","length":3}"#,
    ] {
        let bytes = [
            (header.len() as u32).to_be_bytes().as_slice(),
            header.as_bytes(),
            b"bad",
        ]
        .concat();
        assert!(read_event(&mut bytes.as_slice()).is_err());
    }
    assert!(read_event(&mut [255u8; 4].as_slice()).is_err());
}

#[test]
fn preview_windows_report_their_own_lifetime_without_a_body() {
    let mut bytes = Vec::new();
    for open in [true, false] {
        let header = format!(r#"{{"kind":"window","thread":"one","open":{open}}}"#);
        bytes.extend((header.len() as u32).to_be_bytes());
        bytes.extend(header.bytes());
    }
    let mut stream = bytes.as_slice();
    for expected in [true, false] {
        let Some(super::Event::Window { thread, open }) = read_event(&mut stream).unwrap() else {
            panic!("Missing window state");
        };
        assert_eq!(thread, "one");
        assert_eq!(open, expected);
    }
    assert!(read_event(&mut stream).unwrap().is_none());
}

#[gpui::test]
fn only_the_original_thread_can_receive_the_preview_and_it_stays_a_draft(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_input("Review");
    let send = |thread: &str| Attachment {
        thread: thread.into(),
        text: "button#cancel".into(),
        png: Vec::new(),
    };
    let thread = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let chat = s.focused_chat(window, cx);
            let id = chat.read(cx).id().to_owned();
            assert!(s.attach_preview(send(&id), window, cx).is_ok());
            id
        })
    });
    w.run_until_parked();
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().unwrap().trim(),
        "Review button#cancel"
    );
    click(w, "new-thread");
    w.simulate_input("Other draft");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.attach_preview(send(&thread), window, cx).is_err());
        })
    });
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Other draft")
    );
}

#[test]
fn preview_replies_are_typed_and_cannot_be_interpreted_as_attachments() {
    let body = br#"{"open":true,"granted":false}"#;
    let header = format!(r#"{{"kind":"reply","id":"probe","length":{}}}"#, body.len());
    let bytes = [
        (header.len() as u32).to_be_bytes().as_slice(),
        header.as_bytes(),
        body,
    ]
    .concat();
    let mut stream = bytes.as_slice();
    let Some(super::Event::Reply { id, result }) = read_event(&mut stream).unwrap() else {
        panic!("Unexpected frame kind");
    };
    assert_eq!(id, "probe");
    assert_eq!(
        result.unwrap(),
        serde_json::json!({"open":true,"granted":false})
    );
    assert!(read_event(&mut stream).unwrap().is_none());
}

#[gpui::test]
fn agent_html_captures_stay_static_and_receive_the_actual_helper_failure(cx: &mut TestAppContext) {
    use globe_engine::engine::cli::renders::Preview;
    let (shell, w) = setup(cx);
    let (commands, requests) = async_channel::bounded(2);
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
            s.browser.commands = Some(commands);
            s.browser.window_changed(thread.clone(), true);
            s.preview_html(
                thread.clone(),
                Preview {
                    document: "<p>Review</p><script>let count = 1</script>".into(),
                    width: 390,
                    appearance: Some("dark".into()),
                },
                reply,
                window,
                cx,
            );
            let request = serde_json::to_value(requests.try_recv().unwrap()).unwrap();
            assert_eq!(request["kind"], "html_preview");
            assert_eq!(request["thread"], thread);
            assert_eq!(request["appearance"], "dark");
            assert_eq!(request["width"], 390);
            assert!(request.get("selection").is_none());
            assert!(request.get("interactive").is_none());
            s.browser
                .disconnected("Install the missing browser libraries.");
            assert!(!s.browser.has_window(&thread));
            assert_eq!(
                answer.try_recv().unwrap().unwrap_err(),
                "Install the missing browser libraries."
            );
        });
    });
}

#[cfg(target_os = "linux")]
#[gpui::test]
fn a_direct_request_cannot_use_an_unsupported_linux_browser_action(cx: &mut TestAppContext) {
    use crate::shell::preview::Request;
    use serde_json::json;
    let (shell, w) = setup(cx);
    let (commands, requests) = async_channel::bounded(2);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
            s.browser.commands = Some(commands);
            s.browser.window_changed(thread.clone(), true);
            let tab = uuid::Uuid::new_v4();
            for action in [
                json!({"kind":"evaluate","tabId":tab,"expression":"document.title"}),
                json!({"kind":"close","tabId":tab}),
                json!({"kind":"act","action":"scroll","deltaY":140,"locator":"A"}),
            ] {
                let (reply, answer) = std::sync::mpsc::sync_channel(1);
                s.preview(
                    Request {
                        thread: thread.clone(),
                        action,
                        reply,
                    },
                    window,
                    cx,
                );
                assert!(answer.try_recv().unwrap().is_err());
                assert!(requests.is_empty());
            }
            let (reply, answer) = std::sync::mpsc::sync_channel(1);
            let action = json!({"kind":"act","action":"scroll","deltaY":140,"tabId":tab});
            s.preview(
                Request {
                    thread,
                    action,
                    reply,
                },
                window,
                cx,
            );
            let request = serde_json::to_value(requests.try_recv().unwrap()).unwrap();
            assert_eq!(request["kind"], "preview");
            assert_eq!(request["tabId"], json!(tab));
            assert_eq!(
                request["action"],
                json!({"kind":"act","action":"scroll","deltaY":140})
            );
            s.browser.reply(
                request["id"].as_str().unwrap(),
                Ok(json!({"scrolled":true})),
            );
            assert_eq!(
                answer.try_recv().unwrap().unwrap(),
                json!({"scrolled":true})
            );
        });
    });
}

#[gpui::test]
fn unapproved_queries_cannot_open_a_browser_or_evaluate_arbitrary_code(cx: &mut TestAppContext) {
    use crate::shell::preview::Request;
    use serde_json::json;
    let (shell, w) = setup(cx);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
            for action in [
                json!({"kind":"status"}),
                json!({"kind":"navigate","url":"http://localhost:5173"}),
                json!({"kind":"evaluate","script":"location.href"}),
                json!({"kind":"evaluate","expression":"document.title","tabId":uuid::Uuid::new_v4()}),
                json!({"kind":"click","ref":"fake","script":"location.href"}),
            ] {
                let status = action["kind"] == "status";
                let (reply, answer) = std::sync::mpsc::sync_channel(1);
                s.preview(
                    Request {
                        thread: thread.clone(),
                        action,
                        reply,
                    },
                    window,
                    cx,
                );
                let result = answer.try_recv().unwrap();
                if status {
                    assert_eq!(result.unwrap(), json!({"open":false,"granted":false}));
                } else {
                    assert!(result.is_err());
                }
                assert!(s.browser.commands.is_none());
            }
        });
    });
}

#[gpui::test]
fn declining_an_agent_open_keeps_the_browser_closed(cx: &mut TestAppContext) {
    use crate::shell::preview::Request;
    use serde_json::json;
    let (shell, w) = setup(cx);
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
            let action =
                json!({"kind":"open","url":"http://localhost:5173/","reuseExistingTab":false});
            s.preview(
                Request {
                    thread,
                    action,
                    reply,
                },
                window,
                cx,
            );
            assert!(s.browser.commands.is_none());
        })
    });
    assert!(w.has_pending_prompt());
    w.simulate_prompt_answer("Cancel");
    w.run_until_parked();
    assert!(answer.try_recv().unwrap().is_err());
    shell.read_with(w, |shell, _| assert!(shell.browser.commands.is_none()));

    w.simulate_input("Keep this draft");
    let (commands, issued) = async_channel::bounded(1);
    shell.update(w, |s, _| s.browser.commands = Some(commands));
    for changed in [true, false] {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
                let action = json!({"kind":"open","url":"https://preview.invalid/","reuseExistingTab":false});
                s.preview(Request {thread, action, reply}, window, cx);
                if changed { s.new_thread(window, cx); }
            });
        });
        assert!(w.has_pending_prompt());
        assert!(issued.try_recv().is_err());
        w.simulate_prompt_answer("Open Page");
        w.run_until_parked();
        if changed {
            assert!(answer.try_recv().unwrap().is_err());
            assert!(issued.try_recv().is_err());
        } else {
            let open = serde_json::to_value(issued.try_recv().unwrap()).unwrap();
            assert_eq!(open["kind"], "open");
            assert_eq!(open["url"], "https://preview.invalid/");
            assert_eq!(open["approval"]["reuse"], false);
            let id = open["approval"]["id"].as_str().unwrap();
            shell.update(w, |s, _| s.browser.reply(id, Ok(json!({"granted":false}))));
            assert_eq!(answer.try_recv().unwrap().unwrap()["granted"], false);
        }
    }
}

#[test]
fn agent_actions_have_bounded_inputs_and_a_single_target() {
    use super::actions::Action;
    use serde_json::json;
    for input in [
        json!({"kind":"act","action":"type","locator":"aria-ref=A-2","text":"ok","clear":true}),
        json!({"kind":"act","action":"click","x":120,"y":40}),
        json!({"kind":"act","action":"press","key":"Tab","modifiers":["Shift"]}),
        json!({"kind":"resize","mode":"freeform","width":390,"height":844}),
        json!({"kind":"set_appearance","colorScheme":"dark"}),
        json!({"kind":"wait_for","text":"Ready","timeoutMs":250}),
        json!({"kind":"recording_start"}),
    ] {
        let (action, tab) = Action::parse(input.clone()).unwrap();
        assert!(tab.is_none());
        assert_eq!(serde_json::to_value(action).unwrap(), input);
    }
    for input in [
        json!({"kind":"open","url":"file:///bad"}),
        json!({"kind":"open","url":"https://user:pass@host.example/"}),
        json!({"kind":"act","action":"type","locator":"aria-ref=ref","text":"X".repeat(8193)}),
        json!({"kind":"act","action":"click","x":12}),
        json!({"kind":"act","action":"click","x":12,"y":23,"locator":"aria-ref=A-2"}),
        json!({"kind":"act","action":"press","key":"q","modifiers":["Meta"]}),
        json!({"kind":"act","action":"upload","paths":["/etc/hosts"]}),
        json!({"kind":"resize","mode":"freeform","width":390,"height":80000}),
        json!({"kind":"wait_for","text":"Ready","timeoutMs":99999}),
        json!({"kind":"screenshot","tabId":"bogus"}),
        json!({"kind":"shortcut","command":"toggle"}),
        json!({"kind":"shortcuts","bindings":[]}),
    ] {
        assert!(Action::parse(input).is_err());
    }
}

#[test]
fn page_dialog_and_close_requests_must_name_the_shared_tab() {
    use super::actions::Action;
    use serde_json::json;
    let tab = "64174c34-f6ae-4adb-aa54-79c66b581804";
    let dialog = "6a590a33-d841-497c-8594-9205baaca9dd";
    for mut input in [
        json!({"kind":"evaluate","expression":"document.title"}),
        json!({"kind":"dialog","dialogId":dialog,"accept":false}),
        json!({"kind":"dialog","dialogId":dialog,"accept":true,"promptText":"Test name"}),
        json!({"kind":"close"}),
    ] {
        assert!(Action::parse(input.clone()).is_err());
        input["tabId"] = json!(tab);
        let (action, target) = Action::parse(input.clone()).unwrap();
        assert_eq!(target.as_deref(), Some(tab));
        input.as_object_mut().unwrap().remove("tabId");
        assert_eq!(serde_json::to_value(action).unwrap(), input);
    }
    for input in [
        json!({"kind":"dialog","tabId":tab,"accept":true}),
        json!({"kind":"dialog","tabId":tab,"dialogId":"expired","accept":true}),
        json!({"kind":"dialog","tabId":tab,"dialogId":dialog,"accept":true,"authChallengeId":"x"}),
        json!({"kind":"dialog","tabId":tab,"dialogId":dialog,"accept":true,"promptText":"x".repeat(8193)}),
        json!({"kind":"dialog","tabId":tab,"dialogId":dialog,"accept":false,"promptText":"ignored"}),
        json!({"kind":"close","tabId":tab,"force":true}),
    ] {
        assert!(Action::parse(input).is_err());
    }
}

#[gpui::test]
fn linux_browser_shortcuts_leave_the_terminal_toggle_and_draft_alone(cx: &mut TestAppContext) {
    use crate::shell::{ToggleTerminal, shortcuts::preview::BrowserCommand};
    use gpui::{KeyContext, Keystroke, OperatingSystem, PlatformInfo, PlatformTarget};

    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Linux,
        target: PlatformTarget::Native,
    });
    let (shell, w) = setup(cx);
    let (commands, requests) = async_channel::bounded(2);
    shell.update(w, |s, _| s.browser.commands = Some(commands));
    w.simulate_input("Keep this text");
    w.simulate_keystrokes("ctrl-shift-b");
    let open = serde_json::to_value(requests.try_recv().unwrap()).unwrap();
    assert_eq!(open["kind"], "open");
    assert!(open.get("approval").is_none());
    shell.read_with(w, |s, cx| {
        let chat = s.open_now().upgrade().unwrap();
        assert_eq!(open["thread"], chat.read(cx).id());
        assert_eq!(chat.read(cx).typed(cx), "Keep this text");
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let key = Keystroke::parse_with_os("ctrl-shift-j", OperatingSystem::Linux).unwrap();
        let terminal = [
            KeyContext::parse("TerminalTabs").unwrap(),
            KeyContext::parse("Terminal").unwrap(),
        ];
        let (bindings, _) = keymap.bindings_for_input(&[key], &terminal);
        assert!(
            bindings
                .iter()
                .any(|b| b.action().as_any().is::<ToggleTerminal>())
        );
        assert!(
            bindings
                .iter()
                .all(|b| !b.action().as_any().is::<BrowserCommand>())
        );
    });
}

#[gpui::test]
fn preview_toggle_preserves_the_chat_and_focused_shortcuts_stay_out_of_the_composer(
    cx: &mut TestAppContext,
) {
    use crate::shell::shortcuts::preview::BrowserCommand;
    let (shell, w) = setup(cx);
    let (commands, requests) = async_channel::bounded(8);
    shell.update(w, |s, _| s.browser.commands = Some(commands));
    let next = || serde_json::to_value(requests.try_recv().unwrap()).unwrap();
    w.simulate_keystrokes("secondary-shift-j");
    let open = next();
    assert_eq!(open["kind"], "open");
    let thread = open["thread"].as_str().unwrap();
    shell.update(w, |s, _| s.browser.window_changed(thread.to_owned(), true));
    w.simulate_keystrokes("secondary-shift-j");
    let toggle = next();
    assert_eq!(toggle["kind"], "shortcut");
    assert_eq!(toggle["thread"], thread);
    assert_eq!(toggle["command"], "toggle");
    w.simulate_keystrokes("secondary-=");
    assert!(requests.try_recv().is_err());
    w.dispatch_action(BrowserCommand::Find);
    assert_eq!(next()["command"], "find");

    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("keybindings.json"),
        r#"[
          {"command":"preview.find","key":"mod+alt+y","when":"previewFocus"},
          {"command":"preview.refresh","key":"mod+r","when":"false"}
        ]"#,
    )
    .unwrap();
    shell.update(w, |s, cx| {
        s.preferences = Some(folder.path().join("spaces.json"));
        s.load_shortcuts(cx);
    });
    w.run_until_parked();
    let map = next();
    assert_eq!(map["kind"], "shortcuts");
    let keys = map["bindings"].as_array().unwrap();
    assert!(
        keys.iter()
            .any(|key| key["command"] == "find" && key["key"] == "y" && key["alt"] == true)
    );
    assert!(
        !keys
            .iter()
            .any(|key| key["command"] == "refresh" || key["key"] == "f")
    );
    assert!(
        keys.iter()
            .any(|key| key["command"] == "zoomIn" && key["key"] == "+")
    );
    w.simulate_keystrokes("secondary-alt-y");
    assert!(requests.try_recv().is_err());
}
