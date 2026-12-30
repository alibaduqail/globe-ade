use super::{Panel, Shell};
use crate::{
    chat::tests::{wait_for, worktrees::git},
    shell::tests::{click, setup},
};
use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, px, size};
use std::{fs, path::Path};

fn project<'a>(
    folder: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1200.), px(850.)));
    w.update(|_, app| app.set_reduce_motion(true));
    w.run_until_parked();
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![folder.to_owned()]));
    w.run_until_parked();
    repositories(&shell, w);
    (shell, w)
}

fn repositories(shell: &Entity<Shell>, w: &mut VisualTestContext) {
    w.update(|window, cx| shell.update(cx, |s, cx| s.open_panel(Panel::Repositories, window, cx)));
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        assert!(
            s.repositories.listing.is_some(),
            "{:?}",
            s.repositories.error
        )
    });
}

#[gpui::test]
fn environment_workspace_can_be_cleared_without_overwriting_project_choices(
    cx: &mut TestAppContext,
) {
    use crate::spaces::{Settings, ThreadEnvMode};
    use globe_engine::thread::WorkspaceChoice;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("t3.json"), r#"{"defaultThreadEnvMode":"local"}"#).unwrap();
    let (shell, w) = project(&root, cx);
    let file = dir.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    let choice = |w: &VisualTestContext| {
        shell.read_with(w, |s, cx| {
            let space = &s.spaces[s.active];
            let handle = s
                .engine
                .thread(space.threads[space.selected].read(cx).id())
                .unwrap();
            handle.read(|thread| thread.workspace_choice())
        })
    };
    assert_eq!(choice(w), WorkspaceChoice::Project);
    click(w, "repo-worktree-settings");
    w.run_until_parked();
    click(w, "repo-environment-worktree");
    w.run_until_parked();
    assert_eq!(choice(w), WorkspaceChoice::NewWorktree);
    let saved = Settings::load(&file).unwrap();
    assert_eq!(saved.workspace, Some(ThreadEnvMode::Worktree));
    assert!(saved.projects.iter().all(|p| p.profile.workspace.is_none()));
    click(w, "repo-environment-inherit");
    w.run_until_parked();
    assert_eq!(choice(w), WorkspaceChoice::Project);
    assert!(Settings::load(&file).unwrap().workspace.is_none());
    fs::write(
        root.join("t3.json"),
        r#"{"defaultThreadEnvMode":"worktree"}"#,
    )
    .unwrap();
    click(w, "repo-worktrees-back");
    w.run_until_parked();
    click(w, "repo-refresh");
    w.run_until_parked();
    assert_eq!(choice(w), WorkspaceChoice::NewWorktree);
    assert!(Settings::load(&file).unwrap().workspace.is_none());
}

#[gpui::test]
fn review_and_stage_affect_only_the_chosen_repository(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for sub in ["api", "web"] {
        let path = root.join(sub);
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "--template=", "-b", "main"]);
        fs::write(path.join("shared"), sub).unwrap();
    }
    let (_shell, w) = project(&root, cx);
    click(w, "repo-review-1");
    w.run_until_parked();
    click(w, "git-stage");
    w.run_until_parked();
    assert_eq!(git(&root.join("web"), &["ls-files"]), "shared");
    assert_eq!(git(&root.join("api"), &["ls-files"]), "");
}

fn private_worktree<'a>(
    base: &Path,
    root: &Path,
    tracked: &[&Path],
    cx: &'a mut TestAppContext,
) -> (
    Entity<Shell>,
    &'a mut VisualTestContext,
    globe_engine::engine::ThreadHandle,
) {
    use globe_engine::thread::Action;
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1220.), px(850.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.use_storage(base.join("support"), window, cx);
            if !tracked.is_empty() {
                s.preferences = Some(base.join("support/spaces.json"));
            }
            s.open_folders(vec![root.to_owned()], window, cx);
        });
    });
    w.run_until_parked();
    wait_for(w, "Git project", |w| {
        w.debug_bounds("workspace-local").is_some()
    });
    if !tracked.is_empty() {
        repositories(&shell, w);
        for &folder in tracked {
            click(w, "repo-add");
            w.simulate_path_prompt_response(|_| Some(vec![folder.to_owned()]));
            w.run_until_parked();
        }
        w.simulate_keystrokes("escape");
        w.run_until_parked();
    }
    let thread = shell.read_with(w, |s, cx| {
        let space = &s.spaces[s.active];
        s.engine
            .thread(space.threads[space.selected].read(cx).id())
            .unwrap()
    });
    thread
        .desk(Action::CreateWorktree {
            branch: "topic".into(),
            base: None,
        })
        .unwrap();
    wait_for(w, "new checkout", |_| {
        !thread.busy() && thread.record().worktree().is_some()
    });
    (shell, w, thread)
}

#[gpui::test]
fn independent_repository_requires_a_separate_review_and_stays_private(cx: &mut TestAppContext) {
    use globe_core::runtime::repositories::{Roots, SharedRepository};
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = crate::chat::tests::worktrees::project(&base);
    let source = base.join("api");
    let nested = root.join("nested");
    let untracked = base.join("other");
    for path in [&source, &nested, &untracked] {
        fs::create_dir(path).unwrap();
        git(path, &["init", "--template=", "-b", "main"]);
        fs::write(path.join("file"), "committed").unwrap();
        git(path, &["add", "file"]);
        git(path, &["commit", "-m", "initial"]);
    }
    fs::write(source.join("file"), "local edit").unwrap();
    let (shell, w, thread) = private_worktree(&base, &root, &[&source], cx);
    let cwd = thread.read(|t| t.working_directory());
    let checkout = cwd.join("repos/api");
    repositories(&shell, w);
    click(w, "repo-other");
    w.run_until_parked();
    assert!(w.debug_bounds("repo-independent-1").is_none());
    for id in ["repo-nested-0", "repo-independent-0"] {
        click(w, id);
        w.run_until_parked();
    }
    assert!(w.debug_bounds("repo-nested-confirm").is_none());
    for id in [
        "repo-nested-0",
        "repo-independent-0",
        "repo-nested-cancel",
        "repo-independent-0",
    ] {
        click(w, id);
        w.run_until_parked();
    }
    assert!(!checkout.exists());
    assert!(git(&source, &["branch", "--list", "topic"]).is_empty());
    click(w, "repo-nested-confirm");
    w.run_until_parked();
    assert!(
        w.debug_bounds("repo-review-1").is_some(),
        "{:?}",
        shell.read_with(w, |s, _| s.repositories.error.clone())
    );
    let record = thread.record();
    assert!(record.unsent());
    let companions = &record.worktree().unwrap().companions;
    assert_eq!(companions.len(), 1);
    assert_eq!(companions[0].project(), source);
    assert_eq!(companions[0].relative(), Path::new("repos/api"));
    assert_eq!(git(&checkout, &["branch", "--show-current"]), "topic");
    assert_eq!(
        fs::read_to_string(checkout.join("file")).unwrap(),
        "committed"
    );
    assert_eq!(git(&source, &["branch", "--show-current"]), "main");
    assert_eq!(
        fs::read_to_string(source.join("file")).unwrap(),
        "local edit"
    );
    assert!(!cwd.join("nested").exists() && !cwd.join("repos/other").exists());
    let store = base.join("support");
    assert!(!Roots::read(&store, &root).allows(&source));
    assert!(SharedRepository::read(&store, &root).is_empty());
    click(w, "repo-other");
    w.run_until_parked();
    assert!(w.debug_bounds("repo-independent-0").is_none());
    assert!(w.debug_bounds("repo-nested-0").is_some());
}

#[gpui::test]
fn independent_repository_requires_current_tracking_and_an_unsent_thread(cx: &mut TestAppContext) {
    use crate::chat::tests::worktrees::{agent, idle};
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = crate::chat::tests::worktrees::project(&base);
    let source = base.join("api");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "--template=", "-b", "main"]);
    git(&source, &["commit", "--allow-empty", "-m", "initial"]);
    let (shell, w, thread) = private_worktree(&base, &root, &[&source], cx);
    let checkout = thread.read(|t| t.working_directory()).join("repos/api");
    repositories(&shell, w);
    for id in ["repo-other", "repo-independent-0"] {
        click(w, id);
        w.run_until_parked();
    }
    shell.update(w, |s, _| {
        s.spaces[s.active]
            .project
            .profile
            .tracked_repositories
            .clear();
    });
    click(w, "repo-nested-confirm");
    w.run_until_parked();
    assert!(!checkout.exists());
    assert!(git(&source, &["branch", "--list", "topic"]).is_empty());
    assert!(thread.record().worktree().unwrap().companions.is_empty());
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    shell.update(w, |s, _| {
        s.spaces[s.active]
            .project
            .profile
            .tracked_repositories
            .push(source.clone());
    });
    thread.use_program(agent(&base));
    w.simulate_input("First turn");
    click(w, "send");
    wait_for(w, "first reply", |_| {
        !thread.record().unsent() && idle(&thread)
    });
    repositories(&shell, w);
    click(w, "repo-other");
    w.run_until_parked();
    assert!(w.debug_bounds("repo-independent-0").is_none());
    assert!(!checkout.exists());
}

#[gpui::test]
fn another_repository_is_added_to_a_worktree_only_after_review(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = crate::chat::tests::worktrees::project(&base);
    let source = root.join("services/api");
    fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "--template=", "-b", "main"]);
    fs::write(source.join("file"), "base").unwrap();
    git(&source, &["add", "file"]);
    git(&source, &["commit", "-m", "initial"]);
    fs::write(source.join("file"), "local edit").unwrap();
    let web = root.join("services/web");
    fs::create_dir(&web).unwrap();
    git(&web, &["init", "--template=", "-b", "main"]);
    git(&web, &["commit", "--allow-empty", "-m", "initial"]);
    let (shell, w, thread) = private_worktree(&base, &root, &[], cx);
    let nested = thread.read(|t| t.working_directory()).join("services/api");
    assert!(!nested.exists());
    repositories(&shell, w);
    // A stale last choice must stop the entire selection before the first write.
    for change_base in [true, false] {
        for button in [
            "repo-other",
            "repo-nested-0",
            "repo-nested-1",
            "repo-nested-review",
        ] {
            click(w, button);
            w.run_until_parked();
        }
        if change_base {
            git(
                &web,
                &["commit", "--allow-empty", "-m", "changed during review"],
            );
        } else {
            fs::write(
                root.join("t3.json"),
                r#"{"ignoreRepositories":["services/web"]}"#,
            )
            .unwrap();
        }
        click(w, "repo-nested-confirm");
        w.run_until_parked();
        assert!(shell.read_with(w, |s, _| s.repositories.error.is_some()));
        assert!(thread.record().unsent());
        assert!(!nested.exists());
        assert!(!nested.with_file_name("web").exists());
        assert!(git(&source, &["branch", "--list", "topic"]).is_empty());
        assert!(git(&web, &["branch", "--list", "topic"]).is_empty());
    }
    for button in ["repo-other", "repo-nested-0", "repo-nested-review"] {
        click(w, button);
        w.run_until_parked();
    }
    assert!(!nested.exists());
    click(w, "repo-nested-confirm");
    w.run_until_parked();
    assert_eq!(git(&nested, &["branch", "--show-current"]), "topic");
    assert_eq!(fs::read_to_string(nested.join("file")).unwrap(), "base");
    assert_eq!(
        fs::read_to_string(source.join("file")).unwrap(),
        "local edit"
    );
    assert!(w.debug_bounds("repo-review-1").is_some());
    fs::write(nested.join("file"), "thread edit").unwrap();
    click(w, "repo-review-1");
    w.run_until_parked();
    click(w, "git-stage");
    w.run_until_parked();
    assert_eq!(git(&nested, &["diff", "--cached", "--name-only"]), "file");
    assert_eq!(git(&source, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(git(&root, &["diff", "--cached", "--name-only"]), "");
}

#[gpui::test]
fn creating_and_switching_a_branch_only_changes_the_selected_checkout(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let first = root.join("api");
    let second = root.join("web");
    for path in [&first, &second] {
        fs::create_dir(path).unwrap();
        git(path, &["init", "--template=", "-b", "main"]);
        git(path, &["commit", "--allow-empty", "-m", "start"]);
    }
    let (_shell, w) = project(&root, cx);
    click(w, "repo-branch-0");
    w.run_until_parked();
    w.simulate_input("topic");
    w.run_until_parked();
    click(w, "repo-create-branch");
    w.run_until_parked();
    assert_eq!(git(&first, &["branch", "--show-current"]), "topic");
    assert_eq!(git(&second, &["branch", "--show-current"]), "main");
    for control in [
        "repo-branch-0",
        "repo-branch-option-0",
        "repo-switch-branch",
    ] {
        click(w, control);
        w.run_until_parked();
    }
    assert_eq!(git(&first, &["branch", "--show-current"]), "main");
    assert_eq!(git(&second, &["branch", "--list", "topic"]), "");
}

#[gpui::test]
fn automatic_actions_require_a_separate_revocable_approval(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = crate::chat::tests::worktrees::project(&base);
    let file = base.join("profile/spaces.json");
    let config = r#"{"scripts":[{"name":"Setup","command":"touch ran","runOnWorktreeCreate":true,"async":false}]}"#;
    fs::write(root.join("t3.json"), config).unwrap();
    let (shell, w) = project(&root, cx);
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    let grants = || {
        let saved = crate::spaces::Settings::load(&file).unwrap();
        saved.projects[saved.active]
            .profile
            .environment
            .automatic
            .clone()
    };
    for control in [
        "repo-manage-actions",
        "repo-action-import-0",
        "repo-action-save",
        "repo-action-enable-0",
    ] {
        click(w, control);
        w.run_until_parked();
    }
    assert!(grants().is_empty());
    click(w, "repo-action-allow");
    w.run_until_parked();
    assert_eq!(grants()[0].script().command, "touch ran");
    click(w, "repo-action-revoke-0");
    w.run_until_parked();
    assert!(grants().is_empty());
    assert!(!root.join("ran").exists());
    assert_eq!(fs::read_to_string(root.join("t3.json")).unwrap(), config);
}

#[gpui::test]
fn importing_and_removing_folders_and_scripts_only_changes_personal_settings(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    let sibling = base.join("sibling");
    let file = base.join("spaces.json");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&sibling).unwrap();
    git(&sibling, &["init", "--template=", "-b", "main"]);
    fs::write(sibling.join("keep"), "original").unwrap();
    let config = r#"{"scripts":[{"name":"Server","command":"touch ran","runOnWorktreeCreate":true,"autoOpenPreview":true,"previewUrl":"http://localhost:4321"}]}"#;
    fs::write(root.join("t3.json"), config).unwrap();
    let workspace = root.join("app.code-workspace");
    fs::write(
        &workspace,
        r#"{"folders":[{"path":"."},{"path":"../sibling"}]}"#,
    )
    .unwrap();
    let (shell, w) = project(&root, cx);
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    click(w, "repo-import");
    w.simulate_path_prompt_response(|_| Some(vec![workspace.clone()]));
    w.run_until_parked();
    assert!(w.debug_bounds("repo-review-0").is_none());
    click(w, "repo-import-add-0");
    w.run_until_parked();
    assert!(w.debug_bounds("repo-review-0").is_some());
    click(w, "repo-manage-actions");
    w.run_until_parked();
    click(w, "repo-action-import-0");
    w.run_until_parked();
    click(w, "repo-action-save");
    w.run_until_parked();
    let saved = || {
        let settings = crate::spaces::Settings::load(&file).unwrap();
        settings.projects[settings.active].profile.clone()
    };
    let profile = saved();
    assert_eq!(profile.tracked_repositories, std::slice::from_ref(&sibling));
    assert_eq!(profile.environment.actions[0].command, "touch ran");
    assert!(!profile.environment.setup_worktrees);
    assert!(!root.join("ran").exists() && !sibling.join("ran").exists());
    for button in [
        "repo-action-delete-0",
        "repo-action-confirm-0",
        "repo-actions-back",
        "repo-remove-0",
    ] {
        click(w, button);
        w.run_until_parked();
    }
    assert!(saved().tracked_repositories.is_empty());
    assert!(saved().environment.actions.is_empty());
    assert_eq!(fs::read_to_string(root.join("t3.json")).unwrap(), config);
    assert_eq!(
        fs::read_to_string(sibling.join("keep")).unwrap(),
        "original"
    );
}

#[gpui::test]
fn a_tracked_folder_needs_its_own_revocable_agent_approval(cx: &mut TestAppContext) {
    use globe_core::runtime::repositories::Roots;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    let sibling = base.join("sibling");
    let store = base.join("profile");
    for path in [&root, &sibling, &store] {
        fs::create_dir(path).unwrap();
    }
    git(&sibling, &["init", "--template=", "-b", "main"]);
    let (shell, w) = project(&root, cx);
    shell.update(w, |s, _| s.preferences = Some(store.join("spaces.json")));
    click(w, "repo-add");
    w.simulate_path_prompt_response(|_| Some(vec![sibling.clone()]));
    w.run_until_parked();
    let allowed = || Roots::read(&store, &root).allows(&sibling);
    let shared = || globe_core::runtime::repositories::SharedRepository::read(&store, &root);
    assert!(!allowed());
    assert!(shared().is_empty());
    click(w, "repo-git-request-0");
    w.run_until_parked();
    assert!(shared().is_empty());
    click(w, "repo-git-read-0");
    w.run_until_parked();
    let read = shared();
    assert_eq!(read.len(), 1);
    assert!(!read[0].write && !allowed());
    click(w, "repo-git-revoke-0");
    w.run_until_parked();
    assert!(shared().is_empty());
    click(w, "repo-agent-request-0");
    w.run_until_parked();
    assert!(!allowed());
    click(w, "repo-agent-confirm-0");
    w.run_until_parked();
    assert!(allowed());
    assert!(shared().is_empty());
    click(w, "repo-git-request-0");
    w.run_until_parked();
    click(w, "repo-git-write-0");
    w.run_until_parked();
    assert!(shared()[0].write);
    assert_ne!(shared()[0].id, read[0].id);
    click(w, "repo-agent-revoke-0");
    w.run_until_parked();
    assert!(!allowed());
    assert!(shared()[0].write);
    click(w, "repo-git-revoke-0");
    w.run_until_parked();
    assert!(shared().is_empty());
    assert!(w.debug_bounds("repo-review-0").is_some());
    let saved = crate::spaces::Settings::load(&store.join("spaces.json")).unwrap();
    assert_eq!(
        saved.projects[saved.active].profile.tracked_repositories,
        [sibling]
    );
    click(w, "repo-review-0");
    w.run_until_parked();
    let reviewing = |w: &mut VisualTestContext| {
        shell.read_with(w, |s, cx| {
            let space = &s.spaces[s.active];
            space.threads[space.selected].read(cx).reviewable()
        })
    };
    assert!(reviewing(w));
    repositories(&shell, w);
    click(w, "repo-remove-0");
    w.run_until_parked();
    assert!(!reviewing(w), "the removed folder is still open in Changes");
}

#[gpui::test]
fn a_script_uses_the_project_definition_and_the_selected_checkout(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let service = root.join("service");
    fs::create_dir(&service).unwrap();
    git(&service, &["init", "--template=", "-b", "main"]);
    fs::write(root.join("t3.json"), r#"{"scripts":[{"name":"Check","command":"printf %s \"$T3_PROJECT_ROOT\" > result","runOnWorktreeCreate":true}]}"#).unwrap();
    fs::write(
        service.join("t3.json"),
        r#"{"scripts":[{"name":"Nested","command":"echo wrong > result"}]}"#,
    )
    .unwrap();
    let (_shell, w) = project(&root, cx);
    click(w, "repo-actions-0");
    w.run_until_parked();
    click(w, "t3-script-0");
    w.run_until_parked();
    let result = service.join("result");
    assert!(!result.exists() && !root.join("result").exists());
    fs::write(root.join("t3.json"), "{}").unwrap();
    click(w, "script-run");
    w.run_until_parked();
    wait_for(w, "selected action to finish", |w| {
        w.debug_bounds("script-run").is_some()
    });
    assert_eq!(fs::read_to_string(result).unwrap(), root.to_string_lossy());
    assert!(!root.join("result").exists());
}

#[gpui::test]
fn project_script_shortcut_reviews_the_active_saved_command_and_rejects_stale_work(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    let other = base.join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(root.join("t3.json"),r#"{"scripts":[{"id":"untrusted","name":"Run Tests","command":"printf original > result"}]}"#).unwrap();
    let (shell, w) = project(&root, cx);
    let file = base.join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    for control in [
        "repo-manage-actions",
        "repo-action-import-0",
        "repo-action-save",
    ] {
        click(w, control);
        w.run_until_parked();
    }
    let saved = crate::spaces::Settings::load(&file).unwrap();
    let profile = &saved.projects[saved.active].profile;
    assert_eq!(
        profile.environment.actions[0].id.as_deref(),
        Some("run-tests")
    );
    click(w, "repo-action-key-0");
    w.run_until_parked();
    w.simulate_input("mod+alt+u");
    click(w, "shortcut-save");
    w.run_until_parked();
    click(w, "shortcut-script.run-tests.run");
    w.run_until_parked();
    w.simulate_input("mod+alt+y");
    click(w, "shortcut-save");
    w.run_until_parked();
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(base.join("keybindings.json").exists());
    let local = shell.read_with(w, |s, _| s.active);
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    assert!(shell.read_with(w, |s, _| s.server_view().is_some()));
    w.simulate_keystrokes("secondary-alt-y");
    click(w, "back-to-local");
    w.run_until_parked();
    assert!(w.debug_bounds("script-run").is_none());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.open_folders(vec![other.clone()], window, cx))
    });
    w.run_until_parked();
    w.simulate_keystrokes("secondary-alt-y");
    assert!(w.debug_bounds("script-run").is_none());
    w.update(|window, cx| shell.update(cx, |s, cx| s.switch(local, window, cx)));
    w.run_until_parked();
    fs::write(root.join("t3.json"),r#"{"scripts":[{"id":"run-tests","name":"Run Tests","command":"printf unchecked > result"}]}"#).unwrap();
    w.simulate_keystrokes("secondary-alt-y");
    w.run_until_parked();
    assert!(w.debug_bounds("script-run").is_some());
    assert!(!root.join("result").exists());
    shell.update(w, |s, cx| {
        s.spaces[local].environment.update(cx, |env, cx| {
            env.actions[0].command = "printf changed > result".into();
            cx.notify();
        });
    });
    w.run_until_parked();
    assert!(w.debug_bounds("script-outdated").is_some());
    assert!(!root.join("result").exists());
    w.simulate_keystrokes("secondary-alt-y");
    w.run_until_parked();
    assert!(w.debug_bounds("script-outdated").is_none());
    assert!(!root.join("result").exists());
    click(w, "script-run");
    w.run_until_parked();
    wait_for(w, "confirmed project script", |w| {
        w.debug_bounds("script-run").is_some()
    });
    assert_eq!(fs::read_to_string(root.join("result")).unwrap(), "changed");
    assert!(!other.join("result").exists());
    // A new shell must restore the saved ID and only the replacement shortcut.
    w.update(|_, cx| crate::shell::shortcuts::bind(cx));
    let (_, restarted) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::open(Some(file), window, cx));
        gpui_component::Root::new(shell, window, cx)
    });
    restarted.update(|window, _| window.activate_window());
    restarted.simulate_resize(size(px(1200.), px(850.)));
    restarted.run_until_parked();
    restarted.simulate_keystrokes("secondary-alt-u");
    assert!(restarted.debug_bounds("script-run").is_none());
    restarted.simulate_keystrokes("secondary-alt-y");
    restarted.run_until_parked();
    assert!(restarted.debug_bounds("script-run").is_some());
}
