//! The real composer, split and link, with a temporary Git project and a recorded CLI.
use crate::{
    chat::{
        State,
        tests::{
            wait_for,
            worktrees::{agent, codex, git, idle, project},
        },
    },
    history::History,
    shell::{
        Shell,
        tests::{click, setup},
    },
};
use globe_core::runtime::{InteractionMode, Permissions};
use globe_engine::{
    engine::ThreadHandle,
    thread::{Action, Thread, WorkspaceChoice},
};
use gpui::{
    ClipboardItem, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn open<'a>(
    cx: &'a mut TestAppContext,
    temp: &Path,
) -> (Entity<Shell>, &'a mut VisualTestContext, PathBuf) {
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    let root = project(temp);
    let replay = agent(temp);
    let program = temp.join("provider");
    globe_testing::script(
        &program,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" >> called\nexec '{}' \"$@\"\n",
            replay.display()
        ),
    );
    w.simulate_resize(size(px(1320.), px(840.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |shell, cx| {
            shell.use_storage(temp.join("support"), window, cx);
            shell.engine.use_program(program);
            shell.open_folders(vec![root.clone()], window, cx);
            shell.spaces[shell.active]
                .environment
                .update(cx, |env, cx| {
                    env.setup_worktrees = true;
                    env.setup = "touch ran-setup".into();
                    cx.notify();
                });
        });
    });
    w.run_until_parked();
    wait_for(w, "Git composer", |w| {
        w.debug_bounds("compare-models").is_some()
    });
    (shell, w, root)
}

fn threads(shell: &Entity<Shell>, w: &VisualTestContext) -> Vec<ThreadHandle> {
    shell.read_with(w, |shell, cx| {
        let space = &shell.spaces[shell.active];
        space
            .threads
            .iter()
            .map(|chat| shell.engine.thread(chat.read(cx).id()).unwrap())
            .collect()
    })
}

fn choose(w: &mut VisualTestContext, side: &'static str, model: &'static str, level: &'static str) {
    click(w, side);
    assert!(w.debug_bounds("multi-model-hint").is_none());
    click(w, model);
    click(w, level);
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("model-picker").is_none());
    assert!(w.debug_bounds("compare-review").is_some());
}

fn review(w: &mut VisualTestContext, prompt: &str) {
    w.simulate_input(prompt);
    click(w, "compare-models");
    wait_for(w, "one pinned commit", |w| {
        w.debug_bounds("comparison-base").is_some()
    });
    assert!(w.debug_bounds("send").is_none());
    assert!(w.debug_bounds("git-setup").is_none());
    choose(w, "compare-right", "model-opus", "effort-low");
}

fn finished(w: &mut VisualTestContext, runs: &[ThreadHandle]) {
    wait_for(w, "scripted runs to finish", |_| runs.iter().all(idle));
    w.run_until_parked();
}

fn sent_once(
    run: &ThreadHandle,
    expected: &str,
    effort: &str,
    prompt: &str,
    commit: &str,
) -> PathBuf {
    let record = run.record();
    assert_eq!(run.state(), State::Done, "{:?}", run.error());
    assert_eq!(record.session.turns().len(), 1);
    assert_eq!(record.session.turns()[0].prompt.as_deref(), Some(prompt));
    assert_eq!(record.permissions, Permissions::Manual);
    assert_eq!(record.interaction, InteractionMode::Default);
    assert_eq!(
        run.read(Thread::workspace_choice),
        WorkspaceChoice::NewWorktree
    );
    assert!(record.draft.is_empty());
    assert!(run.queue().is_empty());
    assert!(run.read(|thread| thread.comparison_pin().is_none()));
    let tree = record.worktree().unwrap();
    assert_eq!(tree.base.as_deref(), Some("main"));
    assert_eq!(tree.start, commit);
    let path = run.read(Thread::working_directory);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), commit);
    let args = fs::read_to_string(path.join("called")).unwrap();
    assert_eq!(args.lines().filter(|arg| *arg == "--model").count(), 1);
    assert!(args.contains(&format!("--model\n{expected}\n")), "{args}");
    assert!(args.contains(&format!("--effort\n{effort}\n")), "{args}");
    assert!(args.contains("--permission-mode\nmanual\n"), "{args}");
    let file = fs::read_to_string(path.join("module")).unwrap();
    assert!(file.starts_with("base"));
    assert_eq!(file.matches(prompt.lines().next().unwrap()).count(), 1);
    assert!(!path.join("ran-setup").exists());
    path
}

#[gpui::test]
fn only_confirmation_launches_two_manual_runs_at_the_reviewed_commit(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let before = git(&root, &["rev-parse", "HEAD"]);
    let original = threads(&shell, w).remove(0);
    click(w, "workspace-local");
    assert_eq!(
        original.read(Thread::workspace_choice),
        WorkspaceChoice::Project
    );
    original
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Auto))
        .unwrap();
    review(w, "Compare this");
    choose(w, "compare-left", "model-sonnet", "effort-max");
    w.simulate_keystrokes("shift-enter");
    w.simulate_input("Keep both lines");
    let prompt = "Compare this\nKeep both lines";
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(threads(&shell, w).len(), 1);
    assert_eq!(original.record().draft, prompt);
    assert!(!original.busy() && original.record().unsent());
    assert!(original.record().worktree().is_none());
    assert_eq!(original.record().permissions, Permissions::Auto);

    git(&root, &["commit", "-am", "Later commit"]);
    fs::write(root.join("module"), "my edits").unwrap();
    click(w, "compare-start");
    w.run_until_parked();
    let runs = threads(&shell, w);
    assert_eq!(runs.len(), 2);
    let left = w.debug_bounds("split-left").unwrap();
    let right = w.debug_bounds("split-right").unwrap();
    assert!(left.right() <= right.left());
    assert_eq!(runs[1].id(), original.id());
    finished(w, &runs);
    let a = sent_once(&runs[1], "sonnet", "max", prompt, &before);
    let b = sent_once(&runs[0], "opus", "low", prompt, &before);
    assert_ne!(a, b);
    assert_ne!(a, root);
    assert_ne!(b, root);
    assert_ne!(runs[1].record().title, runs[0].record().title);
    assert!(w.debug_bounds("compare-models").is_none());
    assert!(w.debug_bounds("compare-start").is_none());
    wait_for(w, "review for the chosen copy", |w| {
        w.debug_bounds("bring-ask").is_some()
    });
    assert!(!root.join("called").exists());
    assert_eq!(fs::read_to_string(root.join("module")).unwrap(), "my edits");
}

#[gpui::test]
fn a_keyboard_choice_sends_one_prompt_to_each_provider(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let before = git(&root, &["rev-parse", "HEAD"]);
    let prompt = "Compare both providers";
    w.simulate_input(prompt);
    click(w, "compare-models");
    wait_for(w, "reviewed commit", |w| {
        w.debug_bounds("comparison-base").is_some()
    });
    click(w, "compare-right");
    w.simulate_input("astra");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("model-picker").is_none());
    assert!(w.debug_bounds("compare-review").is_some());
    assert_eq!(threads(&shell, w).len(), 1);

    // The scripted Codex server needs the actual path of its new copy to
    // acknowledge thread/start. Hold checkout until its thread has an ID.
    let gate = shell.read_with(w, |s, _| s.engine.hold_steps());
    click(w, "compare-start");
    w.run_until_parked();
    let runs = threads(&shell, w);
    assert_eq!(runs.len(), 2);
    let right = &runs[0];
    let path = shell.read_with(w, |s, _| {
        s.engine.archive().unwrap().worktree_root(&right.record())
    });
    right.use_program(codex(temp.path(), &path, "gpt-6.3-astra"));
    drop(gate);
    finished(w, &runs);
    let left = sent_once(&runs[1], "fable", "high", prompt, &before);
    assert_ne!(left, path);
    assert_eq!(right.state(), State::Done, "{:?}", right.error());
    assert_eq!(right.record().permissions, Permissions::Manual);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), before);
    let wire = fs::read_to_string(path.join("codex-input")).unwrap();
    let requests = wire
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
    let turns: Vec<_> = requests
        .filter(|request| request["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["params"]["model"], "gpt-6.3-astra");
    assert_eq!(turns[0]["params"]["effort"], "xhigh");
    assert_eq!(turns[0]["params"]["input"][0]["text"], prompt);
    assert!(!path.join("ran-setup").exists());
    assert!(!root.join("codex-input").exists());
}

#[gpui::test]
fn one_failed_checkout_keeps_its_draft_and_only_that_pane_retries(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let before = git(&root, &["rev-parse", "HEAD"]);
    review(w, "Try this once");
    let gate = shell.read_with(w, |s, _| s.engine.hold_steps());
    click(w, "compare-start");
    w.run_until_parked();
    let runs = threads(&shell, w);
    assert_eq!(runs.len(), 2);
    let failed = &runs[0];
    let path = shell.read_with(w, |s, _| {
        s.engine.archive().unwrap().worktree_root(&failed.record())
    });
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("occupied"), "keep").unwrap();
    drop(gate);
    finished(w, &runs);
    assert_eq!(failed.state(), State::Error, "{:?}", failed.error());
    assert!(failed.record().unsent());
    assert_eq!(failed.record().draft, "Try this once");
    assert_eq!(
        failed.read(|thread| thread.comparison_pin().unwrap().commit.clone()),
        before
    );
    assert_eq!(runs[1].state(), State::Done);
    failed.drain_saves();
    let saved = History::new(temp.path().join("support"))
        .load(&root)
        .unwrap();
    assert_eq!(
        saved.iter().find(|r| r.id == failed.id()).unwrap().draft,
        "Try this once"
    );

    // In a narrow split only the selected right pane is visible.
    w.simulate_resize(size(px(820.), px(650.)));
    w.run_until_parked();
    assert!(w.debug_bounds("split-left").is_none());
    assert!(w.debug_bounds("split-right").is_some());
    assert!(w.debug_bounds("comparison-base").is_some());
    assert!(w.debug_bounds("git-setup").is_none());
    assert!(w.debug_bounds("git-repositories-setup").is_none());
    assert!(w.debug_bounds("workspace-local").is_none());
    assert!(w.debug_bounds("compare-models").is_none());
    assert!(w.debug_bounds("thread-error").is_some());
    click(w, "choose-model");
    assert!(w.debug_bounds("model-picker").is_some());
    assert!(w.debug_bounds("multi-model-hint").is_none());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert_eq!(failed.record().draft, "Try this once");
    assert!(w.debug_bounds("comparison-base").is_some());
    fs::rename(&path, temp.path().join("aside")).unwrap();
    git(&root, &["commit", "-am", "Move main"]);
    click(w, "send");
    finished(w, &runs);
    assert_eq!(threads(&shell, w).len(), 2);
    sent_once(&runs[0], "opus", "low", "Try this once", &before);
    sent_once(&runs[1], "fable", "high", "Try this once", &before);
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
}

#[gpui::test]
fn multiple_runs_and_local_commands_cannot_leak_into_a_comparison(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    click(w, "choose-model");
    assert!(w.debug_bounds("multi-model-hint").is_some());
    let opus = w.debug_bounds("model-opus").unwrap().center();
    w.simulate_click(
        opus,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("model-runs-2").is_some());
    assert!(w.debug_bounds("compare-models").is_none());
    click(w, "one-model");
    review(w, "Compare only this draft");
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("/side private question");
    w.run_until_parked();
    click(w, "compare-start");
    w.run_until_parked();
    assert!(w.debug_bounds("compare-review").is_some());
    click(w, "compare-cancel");
    let runs = threads(&shell, w);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].record().draft, "/side private question");
    assert!(runs[0].record().worktree().is_none());
    assert!(!root.join("called").exists());
}

#[gpui::test]
fn a_stale_press_or_duplicate_choice_sends_nothing_and_escape_restores_the_draft(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    w.simulate_resize(size(px(760.), px(560.)));
    w.run_until_parked();
    review(w, "Review");
    let start = w.debug_bounds("compare-start").unwrap();
    let cancel = w.debug_bounds("compare-cancel").unwrap();
    let card = w.debug_bounds("card").unwrap();
    assert!(cancel.right() <= start.left() && start.right() <= card.right());
    assert!(start.bottom() < card.bottom());
    let position = start.center();
    w.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    w.simulate_input(" more");
    w.run_until_parked();
    w.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    assert_eq!(threads(&shell, w).len(), 1);
    choose(w, "compare-left", "model-opus", "effort-max");
    click(w, "compare-start");
    w.run_until_parked();
    assert_eq!(threads(&shell, w).len(), 1);
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("compare-review").is_none());
    assert!(w.debug_bounds("send").is_some());
    w.simulate_input(" text");
    let original = threads(&shell, w).remove(0);
    assert_eq!(original.record().draft, "Review more text");
    assert!(original.record().model.is_none());
    assert!(original.record().unsent() && original.record().worktree().is_none());
    assert!(!root.join("called").exists());
}

#[gpui::test]
fn a_pasted_file_and_a_detached_head_cannot_start_a_comparison(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let original = threads(&shell, w).remove(0);
    w.simulate_input("Review ");
    w.write_to_clipboard(ClipboardItem::new_string("line\n".repeat(1_001)));
    w.simulate_keystrokes("secondary-v");
    wait_for(w, "long paste", |_| {
        original.record().draft.contains("pasted-1.txt")
    });
    click(w, "compare-models");
    assert!(w.debug_bounds("compare-review").is_none());
    assert!(original.record().draft.contains("pasted-1.txt"));
    w.simulate_keystrokes("secondary-a backspace");
    git(&root, &["checkout", "--detach"]);
    w.simulate_input("Try this");
    click(w, "compare-models");
    wait_for(w, "missing local base", |w| {
        w.debug_bounds("compare-error").is_some()
    });
    click(w, "compare-start");
    click(w, "compare-cancel");
    assert_eq!(threads(&shell, w).len(), 1);
    assert_eq!(original.record().draft, "Try this");
    assert!(!original.busy() && original.record().worktree().is_none());
    assert!(!root.join("called").exists());
}

#[gpui::test]
fn a_picture_or_a_changed_model_blocks_an_open_review(cx: &mut TestAppContext) {
    use crate::{accounts::Provider, models::Catalog};
    use gpui::{ClipboardEntry, ExternalPaths};

    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    review(w, "Stay here");
    let picture = temp.path().join("shot.png");
    image::RgbImage::new(4, 4).save(&picture).unwrap();
    let paths = ExternalPaths([picture].into_iter().collect());
    w.write_to_clipboard(ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(paths)],
    });
    w.simulate_keystrokes("secondary-v");
    wait_for(w, "attached picture", |w| {
        w.debug_bounds("picture-remove-0").is_some()
    });
    click(w, "compare-start");
    assert_eq!(threads(&shell, w).len(), 1);
    assert_eq!(threads(&shell, w)[0].record().draft_pictures.len(), 1);
    click(w, "picture-remove-0");

    // The alias is still listed but now points at a different model.
    w.update(|_, cx| {
        let catalog = cx.global_mut::<Catalog>();
        let mut groups = catalog.groups().to_vec();
        groups.retain(|group| group.provider == Provider::Claude);
        let opus = groups[0]
            .entries
            .iter_mut()
            .find(|entry| entry.id == "opus")
            .unwrap();
        opus.resolved = "another-version".into();
        catalog.accept(Provider::Claude, Ok(groups));
    });
    w.run_until_parked();
    click(w, "compare-start");
    assert_eq!(threads(&shell, w).len(), 1);
    let original = threads(&shell, w).remove(0);
    assert!(original.record().draft_pictures.is_empty());
    assert_eq!(original.record().draft, "Stay here");
    assert!(original.record().unsent() && original.record().worktree().is_none());
    assert!(!root.join("called").exists());
}
