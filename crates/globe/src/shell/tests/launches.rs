//! Exercise the same composer over a direct engine and with GLOBE_TEST_LINKED.
use super::{Shell, click, finish_slide, first_run, safety::selected, setup};
use crate::{
    chat::{
        State,
        tests::{
            wait_for,
            worktrees::{agent, git, idle, project},
        },
    },
    history::History,
};
use globe_core::runtime::{InteractionMode, Permissions};
use globe_engine::{
    engine::ThreadHandle,
    thread::{Action, Refusal, Thread, WorkspaceChoice},
};
use gpui::{
    Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, OperatingSystem,
    PlatformInfo, PlatformTarget, TestAppContext, VisualTestContext, px, size,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn open<'a>(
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
    w.simulate_resize(size(px(1280.), px(840.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.use_storage(temp.join("support"), window, cx);
            s.engine.use_program(program);
            s.open_folders(vec![root.clone()], window, cx);
        });
    });
    finish_slide(w);
    wait_for(w, "Git project", |w| {
        w.debug_bounds("workspace-local").is_some()
    });
    (shell, w, root)
}

fn threads(shell: &Entity<Shell>, w: &VisualTestContext) -> Vec<ThreadHandle> {
    shell.read_with(w, |s, cx| {
        s.spaces[s.active]
            .threads
            .iter()
            .map(|chat| s.engine.thread(chat.read(cx).id()).unwrap())
            .collect()
    })
}

fn toggle(w: &mut VisualTestContext, id: &'static str) {
    let position = w.debug_bounds(id).unwrap().center();
    w.simulate_click(
        position,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    w.run_until_parked();
}

fn choose(w: &mut VisualTestContext) {
    click(w, "choose-model");
    assert!(w.debug_bounds("multi-model-hint").is_some());
    toggle(w, "model-opus");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("model-picker").is_none());
    assert!(w.debug_bounds("model-runs-2").is_some());
}

fn untouched(root: &Path) {
    assert_eq!(git(root, &["branch", "--show-current"]), "main");
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "user changes"
    );
    assert!(!root.join("called").exists());
}

fn background_key(w: &mut VisualTestContext) -> Keystroke {
    w.update(|_, cx| {
        Keystroke::parse_with_os("secondary-alt-enter", cx.platform_info().os).unwrap()
    })
}

fn background(w: &mut VisualTestContext) {
    let keystroke = background_key(w);
    w.simulate_keystrokes("secondary-alt-enter");
    w.simulate_event(KeyUpEvent { keystroke });
    w.run_until_parked();
}

fn finished(w: &mut VisualTestContext, thread: &ThreadHandle, turns: usize) {
    wait_for(w, "scripted provider", |_| idle(thread));
    assert_eq!(thread.state(), State::Done, "{:?}", thread.error());
    assert_eq!(thread.record().turn_count(), turns);
    assert!(thread.queue().is_empty());
}

#[gpui::test]
fn draft_repositories_only_add_the_reviewed_checkouts_before_the_first_send(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let (shell, w, root) = open(cx, &base);
    let thread = threads(&shell, w).remove(0);
    let inspect = base.join("inspect");
    globe_testing::script(
        &inspect,
        r#"#!/bin/sh
set -eu
test ! -e docs
test ! -e external
cat api/entry services/web/entry > inspected
exec "${0%/*}/provider" "$@"
"#,
    );
    thread.use_program(inspect);
    let external = base.join("external");
    let tracked = [
        root.join("api"),
        root.join("docs"),
        root.join("services/web"),
        external.clone(),
    ];
    for (path, content) in tracked
        .iter()
        .zip(["api\n", "docs\n", "web\n", "external\n"])
    {
        fs::create_dir_all(path).unwrap();
        git(path, &["init", "--template=", "-b", "main"]);
        fs::write(path.join("entry"), content).unwrap();
        git(path, &["add", "entry"]);
        git(path, &["commit", "-m", "base"]);
        fs::write(path.join("entry"), "local edits").unwrap();
    }
    shell.update(w, |s, _| {
        s.spaces[s.active].project.profile.tracked_repositories = tracked.to_vec();
    });
    let prompt = "Review both services";
    w.simulate_input(prompt);
    click(w, "git-repositories-setup");
    wait_for(w, "worktree setup", |w| {
        w.debug_bounds("git-create").is_some()
    });
    click(w, "git-create");
    wait_for(w, "unsent worktree", |w| {
        !thread.busy()
            && thread.record().worktree().is_some()
            && w.debug_bounds("git-repositories").is_some()
    });
    let cwd = thread.read(Thread::working_directory);
    let branch = git(&cwd, &["branch", "--show-current"]);
    for id in [
        "git-repositories",
        "repo-other",
        "repo-nested-0",
        "repo-nested-1",
        "repo-nested-review",
    ] {
        click(w, id);
        w.run_until_parked();
    }
    assert!(w.debug_bounds("repo-nested-confirm").is_some());
    for id in [
        "repo-nested-cancel",
        "repo-nested-1",
        "repo-nested-2",
        "repo-nested-review",
    ] {
        click(w, id);
        w.run_until_parked();
    }
    assert!(thread.record().unsent());
    for name in ["api", "docs", "services/web"] {
        assert!(!cwd.join(name).exists());
    }
    click(w, "repo-nested-confirm");
    w.run_until_parked();
    assert!(w.debug_bounds("repo-review-2").is_some());
    for name in ["api", "services/web"] {
        let checkout = cwd.join(name);
        assert_eq!(git(&checkout, &["branch", "--show-current"]), branch);
    }
    assert!(!cwd.join("docs").exists());
    assert!(!cwd.join("external").exists());
    for path in [&tracked[1], &external] {
        assert!(git(path, &["branch", "--list", &branch]).is_empty());
    }
    assert!(thread.record().unsent());
    assert!(!cwd.join("called").exists());
    assert!(!cwd.join("inspected").exists());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert_eq!(
        selected(&shell, w).read_with(w, |chat, cx| chat.typed(cx)),
        prompt
    );
    click(w, "send");
    finished(w, &thread, 1);
    assert_eq!(
        fs::read_to_string(cwd.join("inspected")).unwrap(),
        "api\nweb\n"
    );
    assert!(
        fs::read_to_string(cwd.join("module"))
            .unwrap()
            .contains(prompt)
    );
    for path in tracked {
        assert_eq!(
            fs::read_to_string(path.join("entry")).unwrap(),
            "local edits"
        );
        assert_eq!(git(&path, &["branch", "--show-current"]), "main");
    }
    untouched(&root);
}

#[gpui::test]
fn new_thread_after_restart_leaves_a_rewound_fork_unsent(cx: &mut TestAppContext) {
    use crate::shell::Startup;

    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Mac,
        target: PlatformTarget::Native,
    });
    let temp = tempfile::tempdir().unwrap();
    let replay = agent(temp.path());
    let log = temp.path().join("Atlas/module");
    let prompt = "Revise the introduction";
    let (shell, w) = first_run::open(cx, temp.path(), "Atlas");
    shell.read_with(w, |s, _| s.engine.use_program(replay.clone()));
    let parent = threads(&shell, w).remove(0);
    parent.use_program(replay.clone());
    w.simulate_input("Read the outline");
    click(w, "send");
    finished(w, &parent, 1);
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Fork from last reply");
    w.simulate_keystrokes("enter");
    wait_for(w, "fork", |w| w.debug_bounds("begun-bar").is_some());
    let fork = threads(&shell, w).remove(0);
    assert_ne!(fork.id(), parent.id());
    w.simulate_input(prompt);
    click(w, "send");
    finished(w, &fork, 2);
    let review = fork.read(|t| t.review_rewind(1)).unwrap();
    fork.desk(Action::KeepDraft(review.prompt().clone()))
        .unwrap();
    fork.rewind(review.keep_files()).unwrap();
    fork.drain_saves();
    drop(shell);
    w.update(|window, _| window.remove_window());
    w.run_until_parked();
    let before = fs::read_to_string(&log).unwrap();
    assert_eq!(before.matches(prompt).count(), 1);

    // The linked host can already have loaded both threads by the time
    // the window receives its listing. use_program on the engine covers new ones.
    let mut startup = Startup::begin(Some(temp.path().join("spaces.json")));
    let listings = std::mem::take(&mut startup.threads);
    let (shell, w) = cx.add_window_view(|window, cx| {
        let mut shell = Shell::new(startup, window, cx);
        shell.engine.use_program(replay.clone());
        let owner = shell.engine.test_owner();
        for id in [parent.id(), fork.id()] {
            if let Some(thread) = owner.thread(id) {
                thread.use_program(replay.clone());
            }
        }
        for (index, reply) in listings {
            shell.receive_threads(index, reply, window, cx);
        }
        shell
    });
    w.simulate_resize(size(px(1320.), px(840.)));
    wait_for(w, "restored fork", |w| {
        w.debug_bounds("begun-bar").is_some()
    });
    let restored = selected(&shell, w);
    restored.read_with(w, |chat, cx| {
        assert_eq!(chat.id(), fork.id());
        assert_eq!(chat.typed(cx), prompt);
    });
    w.simulate_keystrokes("secondary-n");
    assert!(selected(&shell, w).read_with(w, |chat, _| chat.untouched()));
    w.simulate_keystrokes("secondary-b");
    assert_eq!(selected(&shell, w), restored);

    // With two projects, Enter belongs to the project picker.
    let other = tempfile::tempdir().unwrap();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_folders(
                vec![other.path().into(), temp.path().join("Atlas")],
                window,
                cx,
            );
        });
    });
    w.run_until_parked();
    assert_eq!(selected(&shell, w), restored);
    w.simulate_keystrokes("secondary-n");
    assert!(w.debug_bounds("new-thread-project").is_some());
    w.simulate_keystrokes("enter");
    assert!(selected(&shell, w).read_with(w, |chat, _| chat.untouched()));
    let owner = shell.read_with(w, |s, _| s.engine.test_owner());
    let source = owner.thread(fork.id()).unwrap();
    assert!(idle(&source));
    assert!(source.queue().is_empty());
    assert_eq!(source.record().turn_count(), 1);
    assert_eq!(source.record().draft, prompt);
    assert_eq!(fs::read_to_string(&log).unwrap(), before);

    w.simulate_keystrokes("secondary-b");
    assert_eq!(selected(&shell, w), restored);
    assert_eq!(restored.read_with(w, |chat, cx| chat.typed(cx)), prompt);
    w.simulate_keystrokes("enter");
    finished(w, &source, 2);
    let after = fs::read_to_string(&log).unwrap();
    assert_eq!(
        after.strip_prefix(&before).unwrap().matches(prompt).count(),
        1
    );
}

#[gpui::test]
fn background_start_keeps_the_branch_model_effort_and_plan_in_a_separate_draft(
    cx: &mut TestAppContext,
) {
    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Mac,
        target: PlatformTarget::Native,
    });
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let source = threads(&shell, w).remove(0);
    w.simulate_input("One prompt");
    click(w, "choose-model");
    click(w, "model-opus");
    w.simulate_keystrokes("escape");
    source.desk(Action::SetEffort("high".into())).unwrap();
    source
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Edits))
        .unwrap();
    click(w, "toggle-plan");
    click(w, "git-setup");
    wait_for(w, "choose a base", |w| {
        w.debug_bounds("git-base-1").is_some()
    });
    click(w, "git-base-1");
    click(w, "git-create");
    wait_for(w, "custom worktree", |w| {
        w.debug_bounds("send").is_some() && !source.busy()
    });
    let chat = selected(&shell, w);
    w.update(|window, cx| {
        let draft = chat.read(cx);
        assert!(
            draft.draft_focused(window, cx),
            "checkout should return focus to this composer"
        );
        assert!(
            draft.background_prompt(window, cx).is_some(),
            "background send unavailable after checkout in state {:?}",
            source.state()
        );
    });
    background(w);
    let all = threads(&shell, w);
    assert_eq!(all.len(), 2, "{:?}", source.error());
    let draft = &all[0];
    assert_ne!(draft.id(), source.id());
    let record = draft.record();
    assert_eq!(record.worktree_base(), Some("alternative"));
    assert!(record.worktree().is_none() && record.unsent());
    assert_eq!(draft.choice().id.as_deref(), Some("opus"));
    assert_eq!(record.effort.as_deref(), Some("high"));
    assert_eq!(record.interaction, InteractionMode::Plan);
    assert_eq!(record.permissions, Permissions::Manual);
    assert!(record.draft.is_empty() && record.draft_pictures.is_empty());
    w.simulate_input("Another prompt");
    assert_eq!(draft.record().draft, "Another prompt");
    finished(w, &source, 1);
    assert_eq!(source.record().permissions, Permissions::Edits);
    w.simulate_keystrokes("enter");
    finished(w, draft, 1);
    let paths = [&source, draft].map(|t| t.read(Thread::working_directory));
    assert_ne!(paths[0], paths[1]);
    for (path, message) in paths.iter().zip(["One prompt", "Another prompt"]) {
        assert_eq!(
            fs::read_to_string(path.join("module"))
                .unwrap()
                .matches(message)
                .count(),
            1
        );
    }
    assert_eq!(
        draft.record().worktree().unwrap().base.as_deref(),
        Some("alternative")
    );
    untouched(&root);
}

#[gpui::test]
fn background_followup_visits_the_next_thread_then_opens_a_draft_without_wrapping(
    cx: &mut TestAppContext,
) {
    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Linux,
        target: PlatformTarget::Native,
    });
    let temp = tempfile::tempdir().unwrap();
    let (shell, w) = first_run::open(cx, temp.path(), "Atlas");
    let replay = agent(temp.path());
    shell.read_with(w, |s, _| s.engine.use_program(replay.clone()));
    let first = threads(&shell, w).remove(0);
    first.use_program(replay);
    w.simulate_input("First");
    w.simulate_keystrokes("enter");
    finished(w, &first, 1);
    w.simulate_input("Already drafted");
    w.simulate_keystrokes("ctrl-n");
    let second = threads(&shell, w).remove(0);
    assert_ne!(first.id(), second.id());
    w.simulate_input("Second");
    w.simulate_keystrokes("enter");
    finished(w, &second, 1);
    w.simulate_input("Continue second");
    w.simulate_keystrokes("ctrl-k");
    w.simulate_input("Send and go to next thread");
    w.simulate_keystrokes("enter");
    assert_eq!(
        selected(&shell, w).read_with(w, |c, cx| c.typed(cx)),
        "Already drafted"
    );
    finished(w, &second, 2);
    let keystroke = background_key(w);
    w.simulate_event(KeyDownEvent {
        keystroke,
        is_held: true,
        prefer_character_input: false,
    });
    assert_eq!(first.record().draft, "Already drafted");
    assert!(!first.busy());
    let keystroke = background_key(w);
    w.simulate_event(KeyUpEvent { keystroke });
    w.simulate_keystrokes("ctrl-alt-enter");
    finished(w, &first, 2);
    assert_eq!(threads(&shell, w).len(), 3);
    w.simulate_input("Third");
    assert_eq!(threads(&shell, w)[0].record().draft, "Third");
    let received = fs::read_to_string(temp.path().join("Atlas/module")).unwrap();
    for message in ["Already drafted", "Continue second"] {
        assert_eq!(received.matches(message).count(), 1);
    }
}

#[gpui::test]
fn background_scratch_gets_a_new_folder_without_copying_the_prompt(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w) = first_run::open(cx, temp.path(), "Atlas");
    let replay = agent(temp.path());
    shell.read_with(w, |s, _| s.engine.use_program(replay));
    w.simulate_keystrokes("secondary-alt-n");
    w.run_until_parked();
    let source = threads(&shell, w).remove(0);
    let original = source.record().project;
    assert_eq!(original.parent().unwrap(), temp.path().join("scratch"));
    w.simulate_input("Scratch work");
    click(w, "toggle-plan");
    background(w);
    finished(w, &source, 1);
    let draft = threads(&shell, w).remove(0).record();
    assert_eq!(draft.project.parent(), original.parent());
    assert_ne!(draft.project, original);
    assert!(draft.unsent() && draft.draft.is_empty());
    assert_eq!(draft.interaction, InteractionMode::Plan);
    assert!(original.join("module").exists());
    assert!(!draft.project.join("module").exists());
}

#[gpui::test]
fn background_send_wont_fall_back_to_an_uncommitted_checkout(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Atlas");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(root.join("module"), "uncommitted").unwrap();
    let (shell, w) = first_run::open(cx, temp.path(), "Atlas");
    let source = threads(&shell, w).remove(0);
    source.use_program(agent(temp.path()));
    w.simulate_input("Keep this prompt");
    background(w);
    assert!(source.record().unsent() && !source.busy());
    assert_eq!(source.record().draft, "Keep this prompt");
    assert_eq!(threads(&shell, w).len(), 1);
    assert_eq!(
        fs::read_to_string(root.join("module")).unwrap(),
        "uncommitted"
    );
}

#[gpui::test]
fn background_checkout_failure_restores_only_the_original_thread(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let source = threads(&shell, w).remove(0);
    let gate = shell.read_with(w, |s, _| s.engine.hold_steps());
    let blocked = shell.read_with(w, |s, _| {
        s.engine.archive().unwrap().worktree_root(&source.record())
    });
    fs::create_dir_all(&blocked).unwrap();
    fs::write(blocked.join("occupied"), "keep").unwrap();
    w.simulate_input("Original prompt");
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Start in background");
    w.simulate_keystrokes("enter");
    assert!(source.busy());
    let fresh = selected(&shell, w);
    w.simulate_input("Unrelated draft");
    drop(gate);
    wait_for(w, "failed checkout", |_| !source.busy());
    assert_eq!(source.state(), State::Error);
    assert_eq!(source.record().draft, "Original prompt");
    assert!(source.record().unsent());
    assert_eq!(fresh, selected(&shell, w));
    assert_eq!(fresh.read_with(w, |c, cx| c.typed(cx)), "Unrelated draft");
    assert!(w.debug_bounds("thread-error").is_none());
    w.simulate_keystrokes("secondary-b");
    assert!(w.debug_bounds("thread-error").is_some());
    assert_eq!(
        selected(&shell, w).read_with(w, |c, cx| c.typed(cx)),
        "Original prompt"
    );
    untouched(&root);
}

#[gpui::test]
fn background_keys_ignore_commands_pickers_multiple_models_and_stale_submissions(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let source = threads(&shell, w).remove(0);
    background(w);
    w.simulate_input("/plan");
    w.simulate_keystrokes("escape");
    background(w);
    assert_eq!(source.record().draft, "/plan");
    assert_eq!(source.record().interaction, InteractionMode::Default);
    w.simulate_keystrokes("secondary-a backspace");
    w.simulate_input("Keep");
    w.simulate_keystrokes("shift-enter");
    w.simulate_input("this");
    click(w, "choose-model");
    background(w);
    assert!(w.debug_bounds("model-picker").is_some());
    w.simulate_keystrokes("escape");
    let original = selected(&shell, w);
    let prompt = w.update(|window, cx| original.read(cx).background_prompt(window, cx).unwrap());
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Start in background");
    original.update(w, |c, cx| c.toggle_plan(cx));
    w.simulate_keystrokes("enter");
    assert_eq!(
        source.desk(Action::SubmitIdle(Box::new(prompt))),
        Err(Refusal::Outdated)
    );
    choose(w);
    background(w);
    assert!(w.debug_bounds("model-runs-2").is_some());
    assert_eq!(source.record().draft, "Keep\nthis");
    assert_eq!(selected(&shell, w), original);
    assert_eq!(threads(&shell, w).len(), 1);
    assert!(!source.busy() && source.queue().is_empty());
    assert!(source.record().unsent() && source.record().worktree().is_none());
    untouched(&root);
}

#[gpui::test]
fn background_start_respects_an_explicit_local_workspace_and_terminal_focus(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    let source = threads(&shell, w).remove(0);
    w.simulate_input("Run in this checkout");
    click(w, "workspace-local");
    w.simulate_keystrokes("secondary-j");
    wait_for(w, "terminal", |w| w.debug_bounds("terminal-pane").is_some());
    background(w);
    assert!(w.debug_bounds("terminal-pane").is_some());
    assert_eq!(source.record().draft, "Run in this checkout");
    assert!(!source.busy());
    click(w, "tool-back");
    background(w);
    finished(w, &source, 1);
    let draft = threads(&shell, w).remove(0);
    assert_ne!(source.id(), draft.id());
    assert_eq!(
        draft.read(Thread::workspace_choice),
        WorkspaceChoice::Project
    );
    assert!(source.record().worktree().is_none());
    assert!(
        fs::read_to_string(root.join("module"))
            .unwrap()
            .starts_with("user changes")
    );
    assert!(root.join("called").exists());
}

#[gpui::test]
fn one_submit_runs_each_selected_model_once_in_its_own_worktree(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    w.simulate_input("Compare these files");
    click(w, "workspace-local");
    click(w, "toggle-plan");
    choose(w);
    click(w, "choose-model");
    toggle(w, "model-opus");
    w.simulate_input("Opus");
    w.simulate_keystrokes("shift-enter enter");
    assert!(w.debug_bounds("model-runs-2").is_some());
    let original = threads(&shell, w);
    assert_eq!(original.len(), 1);
    assert!(!original[0].busy());
    assert!(original[0].record().worktree().is_none());
    assert_eq!(original[0].record().draft, "Compare these files");
    click(w, "git-setup");
    wait_for(w, "choose a base", |w| {
        w.debug_bounds("git-base-1").is_some()
    });
    click(w, "git-base-1");
    click(w, "git-create");
    wait_for(w, "custom worktree", |w| {
        w.debug_bounds("send").is_some() && !original[0].busy()
    });
    click(w, "send");
    w.run_until_parked();
    let runs = threads(&shell, w);
    assert_eq!(runs.len(), 2, "{:?}", original[0].error());
    wait_for(w, "both scripted providers", |_| runs.iter().all(idle));
    let mut models = Vec::new();
    let mut paths = Vec::new();
    for run in &runs {
        assert_eq!(run.state(), State::Done, "{:?}", run.error());
        let record = run.record();
        assert_eq!(record.permissions, Permissions::Manual);
        assert_eq!(record.interaction, InteractionMode::Plan);
        assert_eq!(record.turn_count(), 1);
        assert_eq!(
            record.worktree().unwrap().base.as_deref(),
            Some("alternative")
        );
        let path = run.read(|thread| thread.working_directory());
        assert_ne!(path, root);
        let called = fs::read_to_string(path.join("called")).unwrap();
        let flags: Vec<_> = called.lines().collect();
        let model = run.choice().id.unwrap();
        assert!(flags.windows(2).any(|v| v == ["--model", &model]));
        assert!(flags.windows(2).any(|v| v == ["--permission-mode", "plan"]));
        assert_eq!(flags.iter().filter(|flag| **flag == "--model").count(), 1);
        let contents = fs::read_to_string(path.join("module")).unwrap();
        assert_eq!(contents.matches("Compare these files").count(), 1);
        paths.push(path);
        models.push(model);
    }
    models.sort();
    assert_eq!(models, ["fable", "opus"]);
    assert_ne!(paths[0], paths[1]);
    untouched(&root);
    click(w, "choose-model");
    assert!(w.debug_bounds("multi-model-hint").is_none());
}

#[gpui::test]
fn a_failed_sibling_keeps_only_its_own_draft_and_retry_is_isolated(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    w.simulate_input("Review once");
    choose(w);
    let gate = shell.read_with(w, |s, _| s.engine.hold_steps());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let runs = threads(&shell, w);
    assert_eq!(
        runs.len(),
        2,
        "first model {:?}, state {:?}, error {:?}, draft {:?}",
        runs[0].choice(),
        runs[0].state(),
        runs[0].error(),
        runs[0].record().draft
    );
    let failed = runs
        .iter()
        .find(|t| t.choice().id.as_deref() == Some("opus"))
        .unwrap();
    let blocked = shell.read_with(w, |s, _| {
        s.engine.archive().unwrap().worktree_root(&failed.record())
    });
    fs::create_dir_all(&blocked).unwrap();
    fs::write(blocked.join("occupied"), "keep").unwrap();
    w.simulate_keystrokes("enter");
    drop(gate);
    wait_for(w, "one failed checkout", |_| runs.iter().all(idle));
    assert_eq!(failed.state(), State::Error);
    assert_eq!(failed.record().draft, "Review once");
    assert!(failed.record().worktree_base().is_some());
    assert!(failed.record().unsent());
    assert_eq!(runs.iter().filter(|t| t.state() == State::Done).count(), 1);
    failed.drain_saves();
    let saved = History::new(temp.path().join("support"))
        .load(&root)
        .unwrap();
    assert_eq!(
        saved.iter().find(|r| r.id == failed.id()).unwrap().draft,
        "Review once"
    );
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let chat = s.spaces[s.active]
                .threads
                .iter()
                .find(|c| c.read(cx).id() == failed.id())
                .unwrap()
                .clone();
            s.open_thread(&chat, window, cx);
        })
    });
    w.run_until_parked();
    assert!(w.debug_bounds("thread-error").is_some());
    assert!(w.debug_bounds("model-runs-2").is_none());
    untouched(&root);
    fs::rename(blocked, temp.path().join("moved")).unwrap();
    click(w, "send");
    wait_for(w, "retry", |_| idle(failed));
    assert_eq!(failed.state(), State::Done, "{:?}", failed.error());
    assert_eq!(threads(&shell, w).len(), 2);
    for run in runs {
        assert_eq!(run.record().turn_count(), 1);
        assert!(run.record().worktree().is_some());
        assert!(run.queue().is_empty());
    }
    untouched(&root);
}

#[gpui::test]
fn losing_git_never_sends_to_the_project_folder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    w.simulate_input("Never run locally");
    choose(w);
    let moved = temp.path().join("git-offline");
    fs::rename(root.join(".git"), &moved).unwrap();
    click(w, "send");
    let runs = threads(&shell, w);
    assert_eq!(runs.len(), 2);
    wait_for(w, "both checkout refusals", |_| {
        runs.iter().all(|t| !t.busy())
    });
    for run in &runs {
        assert_eq!(run.state(), State::Error);
        assert_eq!(run.record().draft, "Never run locally");
        assert!(run.record().unsent());
        assert!(run.record().worktree_base().is_some());
    }
    fs::rename(moved, root.join(".git")).unwrap();
    untouched(&root);
}

#[gpui::test]
fn a_stale_press_or_invalid_selection_never_starts_a_partial_batch(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (shell, w, root) = open(cx, temp.path());
    w.simulate_input("Do not drop this");
    choose(w);
    let pos = w.debug_bounds("send").unwrap().center();
    w.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
    shell
        .read_with(w, |s, _| s.spaces[s.active].threads[0].clone())
        .update(w, |chat, cx| chat.toggle_plan(cx));
    w.run_until_parked();
    w.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
    let all = threads(&shell, w);
    assert_eq!(all.len(), 1);
    let run = &all[0];
    assert!(!run.busy());
    run.desk(Action::ChangePermissionsAtTheComputer(Permissions::Edits))
        .unwrap();
    // A direct desktop action assumes its caller redraws the affected chat.
    shell
        .read_with(w, |s, _| s.spaces[s.active].threads[0].clone())
        .update(w, |_, cx| cx.notify());
    w.run_until_parked();
    click(w, "send");
    w.run_until_parked();
    assert!(
        run.error().is_some_and(|e| e.contains("Supervised")),
        "state {:?}, error {:?}, model {:?}",
        run.state(),
        run.error(),
        run.choice()
    );
    run.desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
        .unwrap();
    shell
        .read_with(w, |s, _| s.spaces[s.active].threads[0].clone())
        .update(w, |_, cx| cx.notify());
    w.run_until_parked();
    click(w, "choose-model");
    w.simulate_input("missing-model");
    toggle(w, "model-typed-claude");
    w.simulate_keystrokes("escape enter");
    assert!(
        run.error().unwrap().contains("missing-model"),
        "observed {:?}, draft {:?}",
        run.error(),
        run.record().draft
    );
    assert_eq!(run.record().draft, "Do not drop this");
    assert!(run.record().worktree().is_none());
    assert!(run.record().unsent());
    assert_eq!(threads(&shell, w).len(), 1);
    untouched(&root);
    click(w, "one-model");
    click(w, "send");
    wait_for(w, "single send", |_| idle(run));
    assert_eq!(run.state(), State::Done, "{:?}", run.error());
    assert_eq!(threads(&shell, w).len(), 1);
    untouched(&root);
}
