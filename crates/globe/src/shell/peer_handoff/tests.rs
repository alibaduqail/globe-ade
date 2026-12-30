use super::Request;
use crate::{
    chat::tests::wait_for,
    shell::tests::{click, setup},
};
use globe_core::{
    portable::{Exchange, ThreadCopy},
    runtime::Permissions,
};
use globe_engine::{
    engine::cli::{SetupReview, devices::Owner},
    thread::Action,
};
use gpui::{TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};
use std::{sync::mpsc::sync_channel, time::Duration};

#[gpui::test]
fn only_a_reviewed_copy_from_the_same_live_chat_can_be_approved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("source");
    std::fs::create_dir(&project).unwrap();
    let provider = dir.path().join("provider");
    let init = json!({"type":"system","subtype":"init","session_id":"fixture",
        "cwd":project,"model":"claude-haiku-5-5","tools":[]});
    globe_testing::script(
        &provider,
        &format!(
            "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{init}'\nwhile IFS= read -r line; do :; done\n"
        ),
    );
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(620.), px(500.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            s.open_folders(vec![project], window, cx);
        });
    });
    w.run_until_parked();
    let chat = w.update(|window, cx| shell.read(cx).focused_chat(window, cx));
    let handle = w.read(|cx| shell.read(cx).engine.thread(chat.read(cx).id()).unwrap());
    handle
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
        .unwrap();
    wait_for(w, "full access", |_| {
        handle.read(|t| t.record().permissions == Permissions::Bypass)
    });
    w.simulate_input("Source conversation");
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.submit_to(provider, window, cx)));
    wait_for(w, "requesting turn", |w| {
        handle.read(Owner::current).is_some()
            && chat.read_with(w, |chat, cx| {
                chat.draft_text(cx).is_some_and(|s| s.is_empty())
            })
    });
    let owner = handle.read(Owner::current).unwrap();
    w.simulate_input("Keep this draft");
    w.simulate_accessibility_activation();

    let setup = || SetupReview {
        project: handle.read(|t| t.record().project.clone()),
        details: "Branch topic at the reviewed commit".into(),
        background: Some(globe_engine::engine::cli::BackgroundSetup {
            id: uuid::Uuid::nil(),
            stamp: "private-stamp".into(),
            count: 1,
            root: "/test/worktree".into(),
            branch: "topic".into(),
            start: "a".repeat(40),
        }),
        actions: vec![
            ("Prepare checkout".into(), "printf ready\n".repeat(40)),
            ("Check checkout".into(), "test -f prepared".into()),
        ],
    };
    let (send, reply) = sync_channel(1);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.review_handoff(
                "setup".into(),
                owner.thread.clone(),
                Request::Setup(Box::new(setup())),
                window,
                cx,
                move |answer| send.try_send(answer).unwrap(),
            )
        })
    });
    w.run_until_parked();
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    for text in [
        "Branch topic",
        "Prepare checkout",
        "printf ready",
        "Check checkout",
        "test -f prepared",
        "Blocking",
        "Background",
        "Run setup once",
    ] {
        assert!(tree.contains(text), "missing {text}");
    }
    w.executor().advance_clock(Duration::from_secs(1));
    click(w, "handoff-approve");
    assert!(reply.try_recv().is_err());
    w.simulate_keystrokes("end");
    w.update(|window, cx| window.simulate_next_frame(cx));
    w.run_until_parked();
    click(w, "handoff-approve");
    assert!(!tree.contains("private-stamp"));
    assert_eq!(reply.try_recv().unwrap().unwrap(), json!(setup()));
    shell.read_with(w, |s, _| assert!(s.approved_setup.is_some()));
    assert!(w.update(|window, cx| chat.read(cx).draft_focused(window, cx)));

    let pick = |w: &mut VisualTestContext, id: &str| {
        let (send, reply) = sync_channel(1);
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.review_handoff(
                    id.into(),
                    owner.thread.clone(),
                    Request::Destination {
                        project: owner.project.clone(),
                        choices: vec![
                            "Office · https://office.example.test/mcp".into(),
                            "Lab · https://lab.example.test/mcp".into(),
                        ],
                    },
                    window,
                    cx,
                    move |answer| send.try_send(answer).unwrap(),
                )
            })
        });
        w.run_until_parked();
        reply
    };
    let cancelled = pick(w, "destinations");
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    assert!(tree.contains("Choose a destination") && tree.contains("https://lab.example.test/mcp"));
    assert!(w.debug_bounds("handoff-approve").is_none());
    w.simulate_keystrokes("escape");
    assert_eq!(cancelled.try_recv().unwrap().unwrap(), Value::Bool(false));
    let picked = pick(w, "pick-office");
    w.executor().advance_clock(Duration::from_millis(510));
    click(w, "handoff-server-1");
    assert_eq!(picked.try_recv().unwrap().unwrap(), json!(1));
    assert!(w.update(|window, cx| chat.read(cx).draft_focused(window, cx)));
    let review = |w: &mut VisualTestContext, id: &str, has_patch, continuation_prompt| {
        let (send, reply) = sync_channel(1);
        let copy = ThreadCopy::select(
            &owner.thread,
            4,
            [Exchange {
                user: "Review the launch notes".into(),
                assistant: format!("{}Final paragraph", "One more line\n".repeat(60)),
            }]
            .into_iter(),
        )
        .unwrap();
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let request = Request::Copy {
                    project: owner.project.clone(),
                    source_thread: if id == "first" {
                        "selected-child".into()
                    } else {
                        owner.thread.clone()
                    },
                    destination: "https://globe.example.test/team/mcp\nOffice · Atlas · project-42"
                        .into(),
                    title: "Release checklist".into(),
                    copy,
                    continuation_prompt,
                    has_patch,
                };
                s.review_handoff(
                    id.into(),
                    owner.thread.clone(),
                    request,
                    window,
                    cx,
                    move |result| {
                        send.try_send(result).unwrap();
                    },
                );
            });
        });
        w.run_until_parked();
        reply
    };
    let ask = |w: &mut VisualTestContext, id: &str| {
        let draft = (id != "cancel").then(|| {
            format!(
                "Review the warnings.\n{}Check the final build.",
                "Next check\n".repeat(40)
            )
        });
        review(w, id, false, draft)
    };
    w.deactivate_window();
    assert!(ask(w, "background").try_recv().unwrap().is_err());
    w.update(|window, _| window.activate_window());
    w.run_until_parked();
    let first = ask(w, "first");
    assert!(ask(w, "overlap").try_recv().unwrap().is_err());
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    for expected in [
        "AlertDialog",
        &owner.thread,
        "Requesting chat and project",
        "Source child thread",
        "selected-child",
        "Child prompt",
        "https://globe.example.test/team/mcp",
        "project-42",
        "Release checklist",
        "3 omitted",
        "Review the launch notes",
        "Final paragraph",
        "Unsent draft on the destination desktop",
        "Review the warnings.",
        "Check the final build.",
        "Copy with draft",
    ] {
        assert!(tree.contains(expected), "missing {expected}");
    }
    w.simulate_keystrokes("enter secondary-enter space");
    assert!(first.try_recv().is_err());
    w.simulate_keystrokes("escape");
    assert_eq!(first.try_recv().unwrap().unwrap(), Value::Bool(false));
    assert!(w.update(|window, cx| chat.read(cx).draft_focused(window, cx)));
    let cancelled = ask(w, "cancel");
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    assert!(tree.contains("Source chat and project") && !tree.contains("Source child thread"));
    assert!(tree.contains("Copy once") && !tree.contains("Check the final build."));
    click(w, "handoff-cancel");
    assert_eq!(cancelled.try_recv().unwrap().unwrap(), Value::Bool(false));
    let withdrawn = ask(w, "withdrawn");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.finish_handoff("withdrawn", None, window, cx))
    });
    assert!(withdrawn.try_recv().unwrap().is_err());
    let expired = ask(w, "timeout");
    w.executor().advance_clock(Duration::from_secs(300));
    w.run_until_parked();
    assert!(expired.try_recv().unwrap().is_err());
    assert!(w.debug_bounds("handoff-approve").is_none());
    let approved = ask(w, "approve");
    w.executor().advance_clock(Duration::from_secs(1));
    click(w, "handoff-approve");
    assert!(approved.try_recv().is_err());
    w.simulate_keystrokes("end");
    w.update(|window, cx| window.simulate_next_frame(cx));
    w.run_until_parked();
    w.simulate_keystrokes("enter secondary-enter space");
    assert!(approved.try_recv().is_err());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.finish_handoff("withdrawn", None, window, cx))
    });
    click(w, "handoff-approve");
    assert_eq!(approved.try_recv().unwrap().unwrap(), Value::Bool(true));

    let draft = format!(
        "Review the change.\n\nGit base: 0123456789abcdef0123456789abcdef01234567\n\
         diff --git a/main.rs b/main.rs\n--- a/main.rs\n+++ b/main.rs\n@@ -1 +1,161 @@\n\
         -    old();\n{}+\tfinal_call();  \n",
        "+    check();\n".repeat(160)
    );
    let patch = review(w, "patch", true, Some(draft.clone()));
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    for expected in [
        "Send this conversation and code patch?",
        "project-42",
        "Final paragraph",
        "Unsent draft with code patch",
        "No files will change and no agent will start.",
        "Send code and chat",
    ] {
        assert!(tree.contains(expected), "missing {expected}");
    }
    assert!(tree.contains(&serde_json::to_string(&draft).unwrap()));
    assert!(!tree.contains("Copy with draft") && !tree.contains("Copy once"));
    w.executor().advance_clock(Duration::from_secs(1));
    for _ in 0..8 {
        w.simulate_keystrokes("pagedown");
    }
    w.update(|window, cx| window.simulate_next_frame(cx));
    w.run_until_parked();
    let code = w.debug_bounds("handoff-patch").unwrap();
    let viewport = w.debug_bounds("handoff-text").unwrap();
    assert!(code.top() < viewport.top() && code.bottom() > viewport.bottom());
    click(w, "handoff-approve");
    assert!(patch.try_recv().is_err());
    w.simulate_keystrokes("end");
    w.update(|window, cx| window.simulate_next_frame(cx));
    w.run_until_parked();
    let code = w.debug_bounds("handoff-patch").unwrap();
    assert!(
        w.debug_bounds("handoff-text")
            .unwrap()
            .contains(&code.bottom_left())
    );
    click(w, "handoff-approve");
    assert_eq!(patch.try_recv().unwrap().unwrap(), Value::Bool(true));

    let denied = review(w, "decline-patch", true, Some(draft));
    click(w, "handoff-cancel");
    assert_eq!(denied.try_recv().unwrap().unwrap(), Value::Bool(false));
    for invalid in [None, Some(" \n\t".into()), Some("+hidden\u{202e}".into())] {
        let missing = review(w, "invalid-patch", true, invalid);
        assert!(missing.try_recv().unwrap().is_err());
        assert!(w.debug_bounds("handoff-approve").is_none());
    }
    assert!(w.update(|window, cx| chat.read(cx).draft_focused(window, cx)));
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
        Some("Keep this draft")
    );
    for case in ["changed chat", "permission revoked"] {
        let stale = ask(w, case);
        w.executor().advance_clock(Duration::from_secs(1));
        w.simulate_keystrokes("end");
        w.update(|window, cx| window.simulate_next_frame(cx));
        w.run_until_parked();
        if case == "changed chat" {
            w.update(|window, cx| shell.update(cx, |s, cx| s.new_in_project(window, cx)));
        } else {
            handle
                .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
                .unwrap();
            wait_for(w, "permission change", |_| {
                handle.read(|t| t.record().permissions == Permissions::Manual)
            });
        }
        w.run_until_parked();
        click(w, "handoff-approve");
        assert!(stale.try_recv().unwrap().is_err(), "{case}");
        w.update(|window, cx| shell.update(cx, |s, cx| s.open_thread(&chat, window, cx)));
        w.run_until_parked();
    }
    w.update(|_, cx| shell.update(cx, |s, cx| s.shutdown(cx)));
}
