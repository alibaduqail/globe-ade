//! What someone sees who skipped the welcome, or has no CLI yet.
use super::{Shell, click};
use crate::{
    accounts::{Provider, Status},
    chat::Chat,
    models::Catalog,
    shell::{Startup, welcome::Step},
    spaces::{Project, Settings},
    theme::Theme,
};
use globe_core::{
    runtime::{Own, Update},
    session::{Command, Event},
};
use globe_engine::thread::Thread;
use gpui::{AppContext, BorrowAppContext, Entity, TestAppContext, VisualTestContext, px, size};
use std::path::{Path, PathBuf};

/// Opens Globe with one saved space in `folder`, next to its settings.
pub(super) fn open<'a>(
    cx: &'a mut TestAppContext,
    data: &Path,
    folder: &str,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let root: PathBuf = data.join(folder);
    std::fs::create_dir_all(&root).unwrap();
    let file = data.join("spaces.json");
    Settings {
        projects: vec![Project {
            root: root.canonicalize().unwrap(),
            theme: Theme::for_space(0),
            profile: Default::default(),
            last_thread: None,
            groups: Default::default(),
            snoozed: Default::default(),
            used_ms: 0,
            instructions: None,
        }],
        ..Default::default()
    }
    .save(&file)
    .unwrap();
    cx.update(crate::initialize);
    launch(cx, file)
}

pub(in crate::shell) fn launch(
    cx: &mut TestAppContext,
    file: PathBuf,
) -> (Entity<Shell>, &mut VisualTestContext) {
    // The archive answers from a thread of its own.
    cx.executor().allow_parking();
    let startup = Startup::begin(Some(file));
    let (root, cx) = cx.add_window_view(|window, cx| {
        let shell = cx.new(|cx| Shell::new(startup, window, cx));
        gpui_component::Root::new(shell, window, cx)
    });
    let shell = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    (shell, cx)
}

fn continue_with_codex(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let accounts = shell.read_with(cx, |shell, _| shell.subscriptions.clone());
    accounts.update(cx, |view, cx| {
        view.checked(Provider::Claude, Status::Missing, cx);
        view.checked(Provider::Codex, Status::SignedIn(None), cx);
    });
    cx.run_until_parked();
    click(cx, "welcome-next");
}

#[gpui::test]
fn skip_starts_the_first_chat_on_the_ready_provider(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let file = data.path().join("spaces.json");
    cx.update(crate::initialize);
    let (shell, cx) = launch(cx, file.clone());
    continue_with_codex(&shell, cx);
    click(cx, "welcome-skip");
    cx.run_until_parked();
    assert!(cx.debug_bounds("scratch-open").is_some());
    shell.read_with(cx, |s, cx| {
        let chat = s.spaces[0].threads[0].read(cx);
        assert_eq!(chat.model(cx).provider, Provider::Codex);
        assert_eq!(s.engine.spaces()[0].model.provider, Provider::Codex);
    });
    let saved = Settings::load(&file).unwrap();
    assert_eq!(saved.projects[0].profile.model.provider, Provider::Codex);
}

#[gpui::test]
fn skip_keeps_an_explicit_thread_choice(cx: &mut TestAppContext) {
    use globe_engine::thread::Action;

    let data = tempfile::tempdir().unwrap();
    cx.update(crate::initialize);
    let (shell, cx) = launch(cx, data.path().join("spaces.json"));
    continue_with_codex(&shell, cx);
    shell.read_with(cx, |s, cx| {
        let chat = s.spaces[0].threads[0].read(cx);
        let thread = s.engine.thread(chat.id()).unwrap();
        thread.desk(Action::SetModel(Default::default())).unwrap();
    });
    click(cx, "welcome-skip");
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let space = &s.spaces[0];
        assert_eq!(space.project.profile.model.provider, Provider::Codex);
        assert_eq!(
            space.threads[0].read(cx).model(cx).provider,
            Provider::Claude
        );
    });
}

#[gpui::test]
fn only_new_profiles_take_the_ready_provider(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let home = data.path().canonicalize().unwrap();
    cx.update(crate::initialize);
    let (shell, cx) = launch(cx, home.join("spaces.json"));
    continue_with_codex(&shell, cx);
    let fresh = home.join("Fresh");
    let imported = home.join("Imported");
    std::fs::create_dir(&fresh).unwrap();
    std::fs::create_dir(&imported).unwrap();
    // A profile can explicitly choose Claude and leave the model to its CLI.
    let profiles = [(imported.clone(), Default::default())].into();
    shell.update_in(cx, |s, window, cx| {
        let folders = crate::shell::startup::OpenedFolder::read(vec![fresh, imported], None);
        s.add_projects(folders, profiles, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let providers: Vec<_> = s
            .spaces
            .iter()
            .map(|space| space.threads[space.selected].read(cx).model(cx).provider)
            .collect();
        assert_eq!(providers, [Provider::Codex, Provider::Claude]);
    });
    shell.update_in(cx, |s, window, cx| {
        s.welcome_step(Step::Accounts, window, cx)
    });
    continue_with_codex(&shell, cx);
    click(cx, "welcome-skip");
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let space = &s.spaces[s.active];
        assert_eq!(
            space.threads[space.selected].read(cx).model(cx).provider,
            Provider::Claude
        );
    });
    assert!(!home.join("GlobeProjects").exists());
}

#[gpui::test]
fn skip_never_adopts_an_existing_folder_or_follows_a_link(cx: &mut TestAppContext) {
    use std::{fs, os::unix::fs::symlink};

    let data = tempfile::tempdir().unwrap();
    let home = data.path().canonicalize().unwrap();
    let file = home.join("spaces.json");
    let parent = home.join("GlobeProjects");
    let untitled = parent.join("Untitled");
    let other = home.join("Other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("keep"), "mine").unwrap();
    fs::create_dir(&parent).unwrap();
    symlink(&other, &untitled).unwrap();
    cx.update(crate::initialize);
    let (shell, cx) = launch(cx, file.clone());
    click(cx, "welcome-next");
    let refused = |cx: &mut VisualTestContext| {
        click(cx, "welcome-skip");
        cx.run_until_parked();
        assert!(cx.debug_bounds("welcome").is_some());
        assert!(shell.read_with(cx, |s, _| s.engine.spaces().is_empty()));
        assert!(!file.exists());
    };
    refused(cx);
    fs::remove_file(&untitled).unwrap();
    fs::create_dir(&untitled).unwrap();
    refused(cx);
    fs::rename(&parent, home.join("Saved")).unwrap();
    symlink(&other, &parent).unwrap();
    refused(cx);
    assert!(!other.join("Untitled").exists());
    assert_eq!(fs::read_to_string(other.join("keep")).unwrap(), "mine");

    // The same folder can still be opened deliberately.
    click(cx, "welcome-open");
    cx.simulate_path_prompt_response(|_| Some(vec![other.clone()]));
    cx.run_until_parked();
    assert_eq!(Settings::load(&file).unwrap().projects[0].root, other);
    assert!(cx.debug_bounds("error").is_none());
}

fn current(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<Chat> {
    shell.read_with(cx, |s, _| {
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    })
}

#[gpui::test]
fn scratch_picker_shortcut_and_palette_keep_drafts_in_separate_folders(cx: &mut TestAppContext) {
    use globe_core::runtime::Permissions;
    use std::os::unix::fs::PermissionsExt;

    let data = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, data.path(), "Atlas");
    let atlas = current(&shell, w);
    shell.update(w, |s, _| {
        let profile = &mut s.spaces[0].project.profile;
        profile.permissions = Permissions::Bypass;
        profile.environment.setup = "echo project-only".into();
        profile.environment.setup_worktrees = true;
    });
    w.simulate_input("Keep the project draft");
    click(w, "space-menu");
    click(w, "no-project");
    w.run_until_parked();
    let scratch = current(&shell, w);
    let first = scratch.read_with(w, |chat, _| chat.working_directory());
    let root = data.path().join("scratch");
    assert_eq!(first.parent(), Some(root.as_path()));
    for dir in [&root, &first] {
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
    assert!(first.read_dir().unwrap().next().is_none());
    assert!(w.debug_bounds("git-bar").is_none());
    assert!(w.debug_bounds("scratch-open").is_some());
    shell.read_with(w, |s, cx| {
        let chat = scratch.read(cx);
        let handle = s.engine.thread(chat.id()).unwrap();
        assert_eq!(handle.record().permissions, Permissions::Manual);
        assert!(!chat.summary().busy);
        assert_eq!(
            s.spaces[s.active].environment.read(cx),
            &crate::environment::Environment::default()
        );
    });
    w.simulate_input("First scratch note");
    w.simulate_keystrokes("secondary-alt-n");
    w.run_until_parked();
    let second = current(&shell, w).read_with(w, |chat, _| chat.working_directory());
    assert_ne!(first, second);
    assert_eq!(second.parent(), Some(root.as_path()));
    click(w, "new-thread");
    assert!(w.debug_bounds("new-thread-project").is_some());
    assert!(w.debug_bounds("finder-0").is_some());
    assert!(w.debug_bounds("finder-1").is_none());
    assert!(w.debug_bounds("finder-2").is_none());
    w.simulate_input("No project");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let third = current(&shell, w).read_with(w, |chat, _| chat.working_directory());
    assert_ne!(second, third);
    assert!(second.is_dir(), "leaving a thread keeps its files");
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("No project");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let fourth = current(&shell, w).read_with(w, |chat, _| chat.working_directory());
    assert_ne!(third, fourth);
    assert_eq!(fourth.parent(), Some(root.as_path()));
    let saved = Settings::load(&data.path().join("spaces.json")).unwrap();
    assert_eq!(saved.projects.len(), 3, "only the latest blank is kept");
    w.simulate_input("Second scratch note");
    click(w, "scratch-open");
    w.simulate_path_prompt_response(|_| Some(vec![data.path().join("Atlas")]));
    w.run_until_parked();
    assert_eq!(current(&shell, w), atlas);
    assert_eq!(
        atlas
            .read_with(w, |chat, cx| chat.draft_text(cx))
            .as_deref(),
        Some("Keep the project draft")
    );
    for (note, folder) in [
        ("First scratch note", first),
        ("Second scratch note", fourth),
    ] {
        w.simulate_keystrokes("secondary-k");
        w.simulate_input(note);
        w.simulate_keystrokes("enter");
        w.run_until_parked();
        current(&shell, w).read_with(w, |chat, cx| {
            assert_eq!(chat.working_directory(), folder);
            assert_eq!(chat.draft_text(cx).as_deref(), Some(note));
        });
    }
}

#[gpui::test]
fn scratch_from_welcome_restores_the_draft_after_restart(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let file = data.path().join("spaces.json");
    cx.update(crate::initialize);
    let (shell, w) = launch(cx, file.clone());
    w.simulate_resize(size(px(720.), px(600.)));
    w.run_until_parked();
    click(w, "welcome-next");
    click(w, "welcome-scratch");
    w.run_until_parked();
    assert!(w.debug_bounds("welcome").is_none());
    assert!(w.debug_bounds("composer").is_some());
    assert!(!data.path().join("GlobeProjects/Untitled").exists());
    let folder = current(&shell, w).read_with(w, |chat, _| chat.working_directory());
    assert_eq!(folder.parent(), Some(data.path().join("scratch").as_path()));
    w.simulate_input("Coffee tasting notes");
    w.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    w.run_until_parked();
    current(&shell, w).read_with(w, |chat, _| chat.drain());
    drop(shell);
    w.update(|window, _| window.remove_window());
    w.run_until_parked();
    // A replacement link on disk cannot redirect the next host to another folder.
    let saved = data.path().join("saved");
    std::fs::rename(&folder, &saved).unwrap();
    std::os::unix::fs::symlink(&saved, &folder).unwrap();
    let (shell, w) = launch(cx, file.clone());
    assert!(w.debug_bounds("welcome").is_some());
    shell.read_with(w, |s, _| {
        assert!(s.engine.spaces().iter().all(|space| space.root != folder));
    });
    click(w, "welcome-next");
    click(w, "welcome-scratch");
    w.run_until_parked();
    let settings = Settings::load(&file).unwrap();
    assert!(
        settings
            .projects
            .iter()
            .any(|project| project.root == folder)
    );
    drop(shell);
    w.update(|window, _| window.remove_window());
    w.run_until_parked();
    std::fs::remove_file(&folder).unwrap();
    std::fs::rename(&saved, &folder).unwrap();
    let (shell, w) = launch(cx, file);
    let barrier = shell.read_with(w, |s, _| {
        s.engine.archive().unwrap().load("/none".into(), None)
    });
    barrier.recv_blocking().unwrap().unwrap();
    w.run_until_parked();
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Coffee tasting notes");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    current(&shell, w).read_with(w, |chat, cx| {
        assert_eq!(chat.working_directory(), folder);
        assert_eq!(chat.draft_text(cx).as_deref(), Some("Coffee tasting notes"));
    });
    w.simulate_keystrokes("secondary-n");
    w.run_until_parked();
    assert_ne!(
        current(&shell, w).read_with(w, |chat, _| chat.working_directory()),
        folder
    );
}

#[gpui::test]
fn scratch_rejects_a_redirected_folder_without_switching_threads(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, data.path(), "Atlas");
    let project = data.path().join("Atlas");
    std::os::unix::fs::symlink(&project, data.path().join("scratch")).unwrap();
    let original = current(&shell, w);
    w.simulate_input("Stay in Atlas");
    w.simulate_keystrokes("secondary-alt-n");
    w.run_until_parked();
    assert!(w.debug_bounds("error").is_some());
    assert_eq!(current(&shell, w), original);
    assert!(project.read_dir().unwrap().next().is_none());
    assert_eq!(
        original
            .read_with(w, |chat, cx| chat.draft_text(cx))
            .as_deref(),
        Some("Stay in Atlas")
    );
}

#[gpui::test]
fn an_empty_thread_in_the_scratch_folder_offers_a_project(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Workspace");
    cx.simulate_input("make a page for my bakery");

    click(cx, "scratch-open");
    assert!(cx.did_prompt_for_paths());
    let project = data.path().join("Atlas");
    std::fs::create_dir(&project).unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![project]));
    cx.run_until_parked();
    // The project opens as its own space, which is not a scratch folder.
    assert!(cx.debug_bounds("composer").is_some());
    assert!(cx.debug_bounds("scratch-open").is_none());
    // What was typed before there was a project comes along, and leaves no copy.
    let drafts = shell.read_with(cx, |s, cx| {
        let drafts = s.spaces.iter().map(|space| {
            let chat = space.threads[space.selected].read(cx);
            (
                space.project.name(),
                chat.draft_text(cx).unwrap_or_default().to_string(),
            )
        });
        drafts.collect::<Vec<_>>()
    });
    assert_eq!(
        drafts,
        [
            ("Workspace".to_owned(), String::new()),
            ("Atlas".to_owned(), "make a page for my bakery".to_owned())
        ]
    );
}

#[gpui::test]
fn someone_without_a_project_makes_one(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "GlobeProjects/Untitled");
    click(cx, "scratch-new");
    cx.run_until_parked();
    // From inside the app it is one question, and no second welcome.
    assert!(cx.debug_bounds("welcome-brand").is_none());
    let page = cx.debug_bounds("welcome").unwrap();
    let card = cx.debug_bounds("welcome-card").unwrap();
    assert!((card.center().x - page.center().x).abs() < px(1.));
    click(cx, "new-project-make");
    cx.run_until_parked();
    assert!(cx.debug_bounds("new-project-error").is_some(), "no name");
    // What it said was about the name as it was.
    cx.simulate_input("B");
    cx.run_until_parked();
    assert!(cx.debug_bounds("new-project-error").is_none());
    cx.simulate_keystrokes("backspace");
    for (name, git) in [("Bakery", true), ("Notes", false)] {
        if !git {
            cx.update(|window, cx| {
                shell.update(cx, |s, cx| s.welcome_step(Step::New, window, cx));
            });
            cx.run_until_parked();
            click(cx, "new-project-git");
        }
        cx.simulate_input(name);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let folder = data.path().join("GlobeProjects").join(name);
        assert_eq!(folder.join(".git").is_dir(), git);
        shell.read_with(cx, |s, _| {
            let root = &s.spaces[s.active].project.root;
            assert_eq!(*root, folder.canonicalize().unwrap());
        });
        assert!(cx.debug_bounds("welcome").is_none());
        assert!(cx.debug_bounds("folder-note").is_some());
    }

    // A folder that is there already stays as it is.
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| s.welcome_step(Step::New, window, cx));
    });
    cx.run_until_parked();
    cx.simulate_input("Bakery");
    click(cx, "new-project-make");
    cx.run_until_parked();
    assert!(cx.debug_bounds("new-project-error").is_some());
    let elsewhere = data.path().join("elsewhere");
    click(cx, "new-project-change");
    cx.simulate_path_prompt_response(|_| Some(vec![elsewhere.clone()]));
    cx.run_until_parked();
    click(cx, "new-project-make");
    cx.run_until_parked();
    assert!(elsewhere.join("Bakery/.git").is_dir());
}

#[gpui::test]
fn nothing_works_in_a_hidden_folder_or_where_globe_was_started(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let data = tempfile::tempdir().unwrap();
    let startup = Startup::begin(Some(data.path().join("spaces.json")));
    let root = &startup.settings.projects[0].root;
    let home = data.path().canonicalize().unwrap();
    assert_eq!(*root, home.join("GlobeProjects/Untitled"));
    assert!(!root.exists(), "nobody has skipped the welcome yet");
}

#[gpui::test]
fn advice_to_set_up_an_agent_is_a_button(cx: &mut TestAppContext) {
    use crate::models::Catalog;
    use globe_engine::thread::Action;
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    let on_the_page = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("accounts").is_some()
    };
    assert!(cx.debug_bounds("open-accounts").is_none());
    let error = format!("Set it up under {}.", globe_core::runtime::ACCOUNTS);
    shell.read_with(cx, |s, cx| {
        let id = s.spaces[0].threads[0].read(cx).id().to_owned();
        let _ = s
            .engine
            .thread(&id)
            .unwrap()
            .desk(Action::FailFolder(error));
    });
    cx.run_until_parked();
    click(cx, "open-accounts");
    assert!(on_the_page(cx));

    click(cx, "done");
    cx.update_global(|catalog: &mut Catalog, _| {
        **catalog = globe_engine::models::Catalog::loading();
        let missing = "Not installed. Open Settings → Accounts.";
        catalog.accept(Provider::Claude, Err(missing));
    });
    cx.run_until_parked();
    click(cx, "choose-model");
    cx.run_until_parked();
    click(cx, "model-accounts");
    assert!(on_the_page(cx));
}

#[gpui::test]
fn a_missing_agent_is_noticed_while_the_page_is_open(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| s.welcome_step(Step::Accounts, window, cx));
    });
    cx.run_until_parked();
    let accounts = shell.read_with(cx, |shell, _| shell.subscriptions.clone());
    let missing = |cx: &mut VisualTestContext| {
        accounts.update(cx, |view, cx| {
            view.checked(Provider::Claude, Status::Missing, cx);
            view.checked(Provider::Codex, Status::Missing, cx);
            view.asked.clear();
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(4));
        cx.run_until_parked();
        accounts.update(cx, |view, _| std::mem::take(&mut view.asked))
    };
    assert_eq!(missing(cx), [Provider::Claude, Provider::Codex]);
    assert!(cx.debug_bounds("install-Claude Code").is_some());
    click(cx, "copy-install-Claude Code");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert!(copied.unwrap().contains("claude.ai/install.sh"));
    // Nobody looks at the page now, so nothing looks for a program either.
    click(cx, "welcome-next");
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(missing(cx), []);
}

#[gpui::test]
fn a_real_project_has_no_scratch_button(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (_, cx) = open(cx, data.path(), "Atlas");
    assert!(cx.debug_bounds("composer").is_some());
    assert!(cx.debug_bounds("scratch-open").is_none());
}

/// The user leaves for Terminal or a browser and comes back.
fn come_back(cx: &mut VisualTestContext) {
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
}

/// Sets both rows, then returns what Globe looked at again on return.
fn looked_at_on_return(
    shell: &Entity<Shell>,
    claude: Status,
    codex: Status,
    cx: &mut VisualTestContext,
) -> Vec<Provider> {
    let accounts = shell.read_with(cx, |shell, _| shell.subscriptions.clone());
    accounts.update(cx, |view, cx| {
        view.checked(Provider::Claude, claude, cx);
        view.checked(Provider::Codex, codex, cx);
        view.asked.clear();
    });
    come_back(cx);
    accounts.update(cx, |view, _| std::mem::take(&mut view.asked))
}

#[gpui::test]
fn returning_to_globe_looks_again_for_what_was_missing_or_signed_out(cx: &mut TestAppContext) {
    use Provider::{Claude, Codex};
    use Status::{Missing, SignedIn, SignedOut};
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    let in_ = SignedIn(None);

    // Nobody is looking at the accounts, so nothing is checked.
    assert_eq!(looked_at_on_return(&shell, Missing, Missing, cx), []);

    cx.update(|window, cx| {
        shell.update(cx, |s, cx| s.welcome_step(Step::Accounts, window, cx));
    });
    cx.run_until_parked();
    assert_eq!(
        looked_at_on_return(&shell, Missing, SignedOut, cx),
        [Claude, Codex]
    );
    // A second return while those checks still run starts no more.
    let accounts = shell.read_with(cx, |shell, _| shell.subscriptions.clone());
    come_back(cx);
    assert_eq!(accounts.read_with(cx, |view, _| view.asked.len()), 0);
    accounts.update(cx, |view, cx| {
        view.checked(Claude, in_, cx);
        view.checked(Codex, in_, cx);
    });
    assert_eq!(looked_at_on_return(&shell, in_, in_, cx), []);
    assert_eq!(looked_at_on_return(&shell, Missing, in_, cx), [Claude]);

    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.finish_welcome(window, cx);
            s.open_settings(window, cx);
            s.select_panel(crate::shell::settings::Panel::Subscriptions, window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(looked_at_on_return(&shell, in_, SignedOut, cx), [Codex]);
}

#[gpui::test]
fn with_no_cli_the_accounts_page_says_to_install_one(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| s.welcome_step(Step::Accounts, window, cx));
    });
    cx.run_until_parked();
    let accounts = shell.read_with(cx, |shell, _| shell.subscriptions.clone());
    let report = |claude, codex, cx: &mut VisualTestContext| {
        accounts.update(cx, |view, cx| {
            view.checked(Provider::Claude, claude, cx);
            view.checked(Provider::Codex, codex, cx);
        });
        cx.run_until_parked();
    };
    cx.simulate_resize(size(px(720.), px(460.)));
    report(Status::Missing, Status::Missing, cx);
    assert!(cx.debug_bounds("needs-cli").is_some());
    let body = cx.debug_bounds("welcome-accounts").unwrap();
    for target in ["provider-Claude Code", "provider-Codex", "install-Codex"] {
        let row = cx.debug_bounds(target).unwrap();
        assert!(
            row.top() >= body.top() && row.bottom() <= body.bottom(),
            "{target} must be visible before scrolling. {row:?} in {body:?}"
        );
    }
    // The answer stays on screen while Globe looks again.
    come_back(cx);
    assert!(cx.debug_bounds("needs-cli").is_some());
    report(Status::SignedOut, Status::Missing, cx);
    assert!(cx.debug_bounds("needs-cli").is_none());
    assert!(cx.debug_bounds("sign-in-Claude Code").is_some());
    assert!(cx.debug_bounds("provider-Codex").unwrap().bottom() <= body.bottom());
}

#[gpui::test]
fn a_new_sign_in_lists_the_models_again(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    let accounts = shell.read_with(cx, |shell, _| shell.subscriptions.clone());
    let mut report = |status| {
        let asked = |cx: &mut VisualTestContext| {
            cx.read_global(|catalog: &crate::models::Catalog, _| catalog.asked)
        };
        let before = asked(cx);
        accounts.update(cx, |view, cx| view.checked(Provider::Claude, status, cx));
        asked(cx) - before
    };
    assert_eq!(report(Status::Missing), 0);
    assert_eq!(report(Status::SignedOut), 0);
    assert_eq!(report(Status::SignedIn(Some("Pro"))), 1);
    assert_eq!(report(Status::SignedIn(Some("Pro"))), 0, "nothing new");
    assert_eq!(report(Status::ApiKey), 1);
}

#[gpui::test]
fn a_new_thread_says_what_shares_its_folder(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    assert!(cx.debug_bounds("folder-note").is_some());
    assert!(cx.debug_bounds("shared-folder").is_none());
    shell.read_with(cx, |s, cx| {
        let id = s.spaces[0].threads[0].read(cx).id().to_owned();
        let prompt = Event::Sent(Command::Prompt("Go".into()));
        s.engine.thread(&id).unwrap().feed([Update::Event(prompt)]);
    });
    cx.run_until_parked();
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_thread(window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("shared-folder").is_some());
}

#[gpui::test]
fn a_project_asks_once_whether_agents_follow_its_instructions(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    let shown = |cx: &mut VisualTestContext, name| cx.debug_bounds(name).is_some();
    let saved = || {
        let file = Settings::load(&data.path().join("spaces.json")).unwrap();
        file.projects[0].instructions
    };
    let agents = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let answer = |chat: &Entity<Chat>| {
                let thread = s.engine.thread(chat.read(cx).id()).unwrap();
                thread.read(Thread::instructions)
            };
            s.spaces[0].threads.iter().map(answer).collect::<Vec<_>>()
        })
    };
    let start = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let id = s.spaces[0].threads[0].read(cx).id().to_owned();
            let prompt = Event::Sent(Command::Prompt("Go".into()));
            s.engine.thread(&id).unwrap().feed([Update::Event(prompt)]);
        });
        cx.update(|window, cx| shell.update(cx, |s, cx| s.new_thread(window, cx)));
        cx.run_until_parked();
    };
    assert!(!shown(cx, "instructions-bar"), "nothing to follow");

    std::fs::write(data.path().join("Atlas/CLAUDE.md"), "Use tabs").unwrap();
    start(cx);
    assert!(shown(cx, "instructions-bar"));
    assert!(!shown(cx, "instructions-note"));
    assert_eq!(agents(&shell, cx), [None, None]);

    click(cx, "instructions-yes");
    cx.run_until_parked();
    assert!(!shown(cx, "instructions-bar"));
    assert!(shown(cx, "instructions-note"));
    assert_eq!(saved(), Some(true));
    start(cx);
    assert!(!shown(cx, "instructions-bar"), "it asks once");
    assert_eq!(agents(&shell, cx), [Some(true); 3]);

    // Edit space takes it back, but only with Save.
    for (button, answer) in [("profile-cancel", true), ("profile-save", false)] {
        cx.simulate_keystrokes("secondary-shift-e");
        cx.run_until_parked();
        click(cx, "profile-instructions");
        cx.run_until_parked();
        click(cx, button);
        cx.run_until_parked();
        assert_eq!(saved(), Some(answer));
        assert_eq!(agents(&shell, cx), [Some(answer); 3]);
    }
    assert!(!shown(cx, "instructions-bar"));
}

#[gpui::test]
fn the_users_own_setup_is_off_until_chosen_and_stays_as_chosen(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (shell, cx) = open(cx, data.path(), "Atlas");
    let own = |cx: &mut VisualTestContext| cx.update(|_, cx| cx.global::<Catalog>().own());
    // The welcome has only what someone needs to begin.
    let page = |step, cx: &mut VisualTestContext| {
        cx.update(|window, cx| shell.update(cx, |s, cx| s.welcome_step(step, window, cx)));
        cx.run_until_parked();
    };
    page(Step::Accounts, cx);
    assert!(cx.debug_bounds("what-leaves").is_some());
    assert!(cx.debug_bounds("claude-own-setup").is_none());
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.finish_welcome(window, cx);
            s.open_panel(crate::shell::settings::Panel::Subscriptions, window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(own(cx), Own::Nothing);
    assert!(
        cx.debug_bounds("own-programs").is_none(),
        "one step at a time"
    );
    let asked = cx.update(|_, cx| cx.global::<Catalog>().asked);
    click(cx, "own-skills");
    cx.run_until_parked();
    assert_eq!(own(cx), Own::Skills);
    // The commands come from the CLI.
    assert_eq!(cx.update(|_, cx| cx.global::<Catalog>().asked), asked + 1);
    click(cx, "own-programs");
    cx.run_until_parked();
    assert_eq!(own(cx), Own::All);
    assert_eq!(shell.read_with(cx, |shell, _| shell.own), Own::All);
    // The next start brings it back.
    let file = data.path().join("spaces.json");
    assert_eq!(Settings::load(&file).unwrap().own, Own::All);
    cx.update(|_, cx| cx.update_global(|c: &mut Catalog, _| c.set_own(Own::Nothing)));
    let next =
        cx.update(|window, cx| cx.new(|cx| Shell::new(Startup::begin(Some(file)), window, cx)));
    assert_eq!(own(cx), Own::All);
    drop(next);
    // Without the first, there is nothing to add the second to.
    click(cx, "own-skills");
    cx.run_until_parked();
    assert_eq!(own(cx), Own::Nothing);
}

#[gpui::test]
fn clone_from_welcome_opens_the_checkout_with_its_workspace_choice(cx: &mut TestAppContext) {
    use crate::chat::tests::worktrees::git;
    use globe_core::runtime::Permissions;
    use globe_engine::thread::WorkspaceChoice;
    use std::fs;

    let data = tempfile::tempdir().unwrap();
    let file = data.path().join("spaces.json");
    cx.update(crate::initialize);
    let (shell, w) = launch(cx, file.clone());
    w.simulate_resize(size(px(720.), px(500.)));
    w.run_until_parked();
    click(w, "welcome-next");
    w.run_until_parked();
    click(w, "welcome-new");
    click(w, "new-project-clone");
    w.run_until_parked();
    assert!(w.debug_bounds("new-project-git").is_none());
    let root = data.path().canonicalize().unwrap();
    let source = root.join("Globe 草.git");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "--template=", "-b", "main"]);
    fs::write(source.join("t3.json"), r#"{"defaultThreadEnvMode":"local","scripts":[{"name":"Setup","command":"touch ran","runOnWorktreeCreate":true}]}"#).unwrap();
    git(&source, &["add", "t3.json"]);
    git(&source, &["commit", "-m", "Workspace"]);
    w.simulate_input(source.to_str().unwrap());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let cloned = root.join("GlobeProjects/Globe 草");
    assert!(w.debug_bounds("welcome").is_none());
    assert!(w.debug_bounds("composer").is_some());
    assert_eq!(
        git(&cloned, &["remote", "get-url", "origin"]),
        source.to_str().unwrap()
    );
    assert!(!cloned.join("ran").exists());
    assert_eq!(Settings::load(&file).unwrap().projects[0].root, cloned);
    shell.read_with(w, |s, cx| {
        assert_eq!(s.spaces.len(), 1);
        let space = &s.spaces[s.active];
        assert_eq!(space.project.root, cloned);
        let handle = s
            .engine
            .thread(space.threads[space.selected].read(cx).id())
            .unwrap();
        handle.read(|thread| {
            assert_eq!(thread.workspace_choice(), WorkspaceChoice::Project);
            assert_eq!(thread.record().permissions, Permissions::Manual);
            assert!(thread.vacant());
        });
    });
}

#[gpui::test]
fn clone_retries_invalid_input_and_keeps_existing_folders_and_drafts(cx: &mut TestAppContext) {
    use crate::chat::tests::worktrees::{git, project};
    use std::fs;

    let data = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, data.path(), "Atlas");
    let atlas = current(&shell, w);
    w.simulate_input("Stay here");
    click(w, "space-menu");
    click(w, "clone-repository");
    w.run_until_parked();
    assert!(w.debug_bounds("clone-origin").is_some());
    click(w, "welcome-back");
    w.run_until_parked();
    assert_eq!(current(&shell, w), atlas);
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Clone repository");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    w.simulate_input("--upload-pack=wrong");
    w.simulate_resize(size(px(640.), px(460.)));
    click(w, "new-project-make");
    w.run_until_parked();
    let error = w.debug_bounds("new-project-error").unwrap();
    let change = w.debug_bounds("new-project-change").unwrap();
    let make = w.debug_bounds("new-project-make").unwrap();
    assert!(
        change.bottom() <= error.top() && error.bottom() < make.top(),
        "Change {change:?}, validation error {error:?} and submit {make:?} must stay separate"
    );

    let root = data.path().canonicalize().unwrap();
    let target = root.join("Folder 草");
    fs::create_dir(&target).unwrap();
    let source = project(&root);
    let taken = target.join("sample project");
    fs::create_dir(&taken).unwrap();
    fs::write(taken.join("keep"), "untouched").unwrap();
    click(w, "new-project-change");
    w.simulate_path_prompt_response(|_| Some(vec![target.clone()]));
    w.run_until_parked();
    click(w, "clone-origin");
    w.simulate_keystrokes("secondary-a");
    w.simulate_input(source.to_str().unwrap());
    click(w, "new-project-make");
    w.run_until_parked();
    assert!(w.debug_bounds("new-project-error").is_some());
    assert_eq!(fs::read_to_string(taken.join("keep")).unwrap(), "untouched");
    assert!(!taken.join(".git").exists());
    assert_eq!(current(&shell, w), atlas);

    click(w, "new-project-name");
    w.simulate_input("../escape");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(!root.join("escape").exists());
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("../escape")
    );
    assert!(w.debug_bounds("new-project-error").is_some());
    w.simulate_input("Second copy");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let clone = target.join("Second copy");
    assert!(w.debug_bounds("welcome").is_none());
    assert_eq!(
        current(&shell, w).read_with(w, |chat, _| chat.working_directory()),
        clone
    );
    assert_eq!(git(&clone, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(clone.join("module")).unwrap(), "base");
    assert_eq!(
        fs::read_to_string(source.join("module")).unwrap(),
        "user changes"
    );
    assert_eq!(
        atlas
            .read_with(w, |chat, cx| chat.draft_text(cx))
            .as_deref(),
        Some("Stay here")
    );
    assert_eq!(target.read_dir().unwrap().count(), 2);
}

#[gpui::test]
fn clone_cancel_and_failed_source_leave_the_destination_available(cx: &mut TestAppContext) {
    use crate::chat::tests::worktrees::project;
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let (shell, w) = open(cx, &root, "Atlas");
    let old = current(&shell, w);
    let source = project(&root);
    let parent = root.join("Destination");
    std::fs::create_dir(&parent).unwrap();
    click(w, "space-menu");
    click(w, "clone-repository");
    click(w, "new-project-change");
    w.simulate_path_prompt_response(|_| Some(vec![parent.clone()]));
    w.run_until_parked();
    click(w, "clone-origin");
    w.simulate_input(root.join("Atlas").to_str().unwrap());
    w.simulate_keystrokes("enter");
    assert!(w.debug_bounds("new-project-error").is_some());
    assert!(parent.read_dir().unwrap().next().is_none());
    assert_eq!(current(&shell, w), old);

    click(w, "clone-origin");
    w.simulate_keystrokes("secondary-a");
    w.simulate_input(source.to_str().unwrap());
    assert!(w.debug_bounds("new-project-error").is_none());
    // Dispatch both keys before the background executor runs the transfer.
    w.simulate_keystrokes("enter escape");
    assert!(w.debug_bounds("new-project-error").is_some());
    assert!(parent.read_dir().unwrap().next().is_none());
    assert_eq!(current(&shell, w), old);
    click(w, "new-project-make");
    w.run_until_parked();
    assert!(w.debug_bounds("welcome").is_none());
    assert!(parent.join("sample project/.git").is_dir());
}
