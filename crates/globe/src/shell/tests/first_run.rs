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
fn open<'a>(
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
    launch(cx, file)
}

fn launch(cx: &mut TestAppContext, file: PathBuf) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    // The archive answers from a thread of its own.
    cx.executor().allow_parking();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let shell = cx.new(|cx| Shell::new(Startup::begin(Some(file)), window, cx));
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
    let (shell, cx) = launch(cx, home.join("spaces.json"));
    continue_with_codex(&shell, cx);
    let fresh = home.join("Fresh");
    let imported = home.join("Imported");
    std::fs::create_dir(&fresh).unwrap();
    std::fs::create_dir(&imported).unwrap();
    // A profile can explicitly choose Claude and leave the model to its CLI.
    let profiles = [(imported.clone(), Default::default())].into();
    shell.update_in(cx, |s, window, cx| {
        s.add_projects(vec![fresh, imported], profiles, window, cx);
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
    report(Status::Missing, Status::Missing, cx);
    assert!(cx.debug_bounds("needs-cli").is_some());
    // The answer stays on screen while Globe looks again.
    come_back(cx);
    assert!(cx.debug_bounds("needs-cli").is_some());
    report(Status::SignedOut, Status::Missing, cx);
    assert!(cx.debug_bounds("needs-cli").is_none());
    assert!(cx.debug_bounds("sign-in-Claude Code").is_some());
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
