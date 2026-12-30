use crate::shell::tests::{click, setup};
use gpui::{TestAppContext, px, size};

#[gpui::test]
fn reviewed_turn_links_scroll_without_replacing_the_draft_or_opening_other_threads(
    cx: &mut TestAppContext,
) {
    use crate::history::{Record, millis};
    use globe_engine::engine::space_id;
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1100.), px(600.)));
    let (chat, background, target, other) = w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            let root = s.spaces[s.active].project.root.clone();
            let mut record = Record::new(root.clone());
            record.title = "Review notes".into();
            record.updated_ms = millis(std::time::SystemTime::now());
            record.draft = "Unsent thoughts".into();
            for number in 1..=60 {
                record
                    .session
                    .import_exchange(format!("Question {number:03}"), "Answer".into());
            }
            record
                .sources
                .insert(59, globe_engine::history::Source::default());
            let url = |id: &str| format!("globe://threads/{}/{id}?turn=12", space_id(&root));
            let target = url(&record.id);
            let mut unrelated = Record::new(root.clone());
            unrelated.title = "Other project notes".into();
            unrelated.session = record.session.clone();
            unrelated.updated_ms = record.updated_ms;
            let other = url(&unrelated.id);
            let background = s.list_first(s.active, unrelated, window, cx);
            let chat = s.list_first(s.active, record, window, cx);
            s.open_thread(&chat, window, cx);
            (chat, background, target, other)
        })
    });
    w.run_until_parked();
    // The link came from the history tool. Give it access only to the
    // conversation we selected, just as a user does in the composer.
    click(w, "handoff-toggle");
    w.run_until_parked();
    let sees_target = |w: &mut gpui::VisualTestContext| {
        w.debug_bounds("live-turn-12").is_some_and(|row| {
            w.debug_bounds("live-transcript")
                .unwrap()
                .contains(&row.center())
        })
    };
    assert!(!sees_target(w));
    let link = super::LocalThread::parse(&target).unwrap();
    w.update(|_, cx| background.update(cx, |_, cx| cx.emit(link.clone())));
    w.run_until_parked();
    assert!(!shell.read_with(w, |s, _| s.reviewing_prompt_link()));
    w.update(|_, cx| chat.update(cx, |_, cx| cx.emit(link)));
    w.run_until_parked();
    assert!(!sees_target(w));
    click(w, "prompt-current");
    w.run_until_parked();
    assert!(
        sees_target(w),
        "turn {:?}, viewport {:?}, last {:?}, review {:?}",
        w.debug_bounds("live-turn-12"),
        w.debug_bounds("live-transcript"),
        w.debug_bounds("live-turn-60"),
        w.debug_bounds("prompt-current")
    );
    w.update(|window, cx| shell.update(cx, |s, cx| s.open_prompt_link(&other, window, cx)));
    w.run_until_parked();
    assert!(w.debug_bounds("prompt-current").is_none());
    assert!(w.debug_bounds("prompt-server").is_none());
    assert_eq!(
        shell.read_with(w, |s, _| s.open_now().entity_id()),
        chat.entity_id()
    );
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.stash_draft(cx).unwrap().text, "Unsent thoughts");
        assert!(!chat.summary().at_work);
    });
}

#[gpui::test]
fn matching_and_scratch_drafts_preserve_the_original_thread_and_checkout(cx: &mut TestAppContext) {
    use crate::{chat::tests::worktrees::git, shell::tests::first_run::launch};
    use std::fs;

    let profile = tempfile::tempdir().unwrap();
    let data = profile.path().canonicalize().unwrap();
    let root = data.join("Atlas");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "--template=", "-b", "main"]);
    git(
        &root,
        &[
            "config",
            "--local",
            "remote.origin.url",
            "git@github.com:example/atlas.git",
        ],
    );
    let settings = data.join("spaces.json");
    fs::write(
        &settings,
        serde_json::json!({"projects":[{
            "root":root,"profile":{"name":"Atlas"},
            "theme":{"top":"Rose","bottom":"Iris","grain":50}
        }]})
        .to_string(),
    )
    .unwrap();
    cx.update(crate::initialize);
    let (shell, w) = launch(cx, settings);
    let current =
        |w: &gpui::VisualTestContext| shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    let first = current(w);
    w.simulate_input("First draft");
    w.run_until_parked();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let url = "https://app.t3.codes/new?repo=example/atlas&prompt=Second+draft&checkout=other&send=1";
            s.open_prompt_link(url, window, cx);
        })
    });
    w.run_until_parked();
    click(w, "prompt-project");
    w.run_until_parked();
    let second = current(w);
    assert_ne!(first.entity_id(), second.entity_id());
    second.read_with(w, |chat, cx| {
        assert_eq!(chat.stash_draft(cx).unwrap().text, "Second draft");
        assert!(!chat.summary().at_work);
    });
    assert_eq!(git(&root, &["symbolic-ref", "--short", "HEAD"]), "main");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_prompt_link(
                "globe://new?prompt=Third+draft&permissions=full",
                window,
                cx,
            )
        })
    });
    w.run_until_parked();
    click(w, "prompt-scratch");
    w.run_until_parked();
    let scratch = current(w);
    scratch.read_with(w, |chat, cx| {
        assert!(chat.working_directory().starts_with(data.join("scratch")));
        assert_eq!(chat.stash_draft(cx).unwrap().text, "Third draft");
        assert!(!chat.summary().bypass);
        assert!(!chat.summary().at_work);
    });
    first.read_with(w, |chat, cx| {
        assert_eq!(chat.stash_draft(cx).unwrap().text, "First draft")
    });
}

#[gpui::test]
fn pasted_links_cannot_replace_a_draft_that_changed_during_review(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(980.), px(720.)));
    w.simulate_input("Existing draft");
    w.run_until_parked();
    let current = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    w.update(|window, cx| shell.update(cx, |s, cx| s.open_prompt_link_dialog(window, cx)));
    w.run_until_parked();
    w.simulate_input("https://app.t3.codes/new?prompt=Incoming");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    click(w, "prompt-current");
    w.run_until_parked();
    w.update(|window, cx| {
        current.update(cx, |chat, cx| {
            chat.replace_stash_draft("Later edit".into(), window, cx);
        });
    });
    w.run_until_parked();
    click(w, "prompt-replace");
    w.run_until_parked();
    assert!(w.debug_bounds("prompt-replace").is_none());
    current.read_with(w, |chat, cx| {
        assert_eq!(chat.stash_draft(cx).unwrap().text, "Later edit");
        assert!(!chat.summary().at_work);
    });
}

#[gpui::test]
fn review_requires_a_second_choice_to_replace_text_and_never_submits(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1100.), px(740.)));
    w.simulate_input("In progress");
    w.run_until_parked();
    let current = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    let before = current.read_with(w, |chat, cx| chat.model(cx));
    let open = |w: &mut gpui::VisualTestContext| {
        let url =
            "t3code://new?prompt=Re%E2%80%8Bview+this&provider=made-up&permissions=full&send=1";
        w.update(|window, cx| shell.update(cx, |s, cx| s.open_prompt_link(url, window, cx)));
        w.run_until_parked();
    };
    open(w);
    assert!(w.debug_bounds("prompt-hidden").is_some());
    assert!(w.debug_bounds("prompt-fallback").is_some());
    click(w, "prompt-current");
    w.run_until_parked();
    assert!(w.debug_bounds("prompt-replace").is_some());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    current.read_with(w, |chat, cx| {
        assert_eq!(chat.stash_draft(cx).unwrap().text, "In progress");
    });
    open(w);
    click(w, "prompt-current");
    w.run_until_parked();
    click(w, "prompt-replace");
    w.run_until_parked();
    current.read_with(w, |chat, cx| {
        assert_eq!(chat.stash_draft(cx).unwrap().text, "Review this");
        assert_eq!(chat.model(cx), before);
        assert!(!chat.summary().at_work);
    });
    assert!(w.debug_bounds("prompt-review").is_none());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.copy_prompt_link(&current, false, window, cx))
    });
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("https://app.t3.codes/new?prompt=Review+this")
    );
}
