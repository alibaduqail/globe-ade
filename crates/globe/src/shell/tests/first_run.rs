//! What someone sees who skipped the welcome, or has no CLI yet.
use super::{Shell, click};
use crate::{
    accounts::{Provider, Status},
    shell::{Startup, welcome::Step},
    spaces::{Project, Settings},
    theme::Theme,
};
use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, px, size};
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
            used_ms: 0,
        }],
        ..Default::default()
    }
    .save(&file)
    .unwrap();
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

#[gpui::test]
fn an_empty_thread_in_the_scratch_folder_offers_a_project(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (_, cx) = open(cx, data.path(), "Workspace");

    click(cx, "scratch-open");
    assert!(cx.did_prompt_for_paths());
    let project = data.path().join("Atlas");
    std::fs::create_dir(&project).unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![project]));
    cx.run_until_parked();
    // The project opens as its own space, which is not a scratch folder.
    assert!(cx.debug_bounds("composer").is_some());
    assert!(cx.debug_bounds("scratch-open").is_none());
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
