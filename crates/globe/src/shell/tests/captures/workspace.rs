//! Drive a real Shell over the test host's private socket. No prompt is sent.
use super::{capture, platform};
use crate::{
    chat::tests::worktrees::git,
    cli::moves::desktop,
    history::{History, Record, millis},
    shell::{
        OpenBoard, OpenRepositories, OpenWorkflows, Panel, Shell,
        board::tests::{hear, script, script::posted},
        host::tests::{Served, until},
        moves::Way,
        reading::{ToEnd, ToStart},
        tests::{click, safety::selected},
    },
    spaces::Settings,
    theme::Theme,
};
use globe_engine::{
    board::By,
    engine::{
        cli::schedules::{Destination, Schedule, Spec},
        space_id,
    },
};
use gpui::{Entity, HeadlessAppContext, TestAppContext, VisualTestContext, px, size};
use std::{fs, path::Path, time::SystemTime};

const NORMAL: (f32, f32) = (1320., 940.);
const NARROW: (f32, f32) = (760., 680.);
const NOTES: &str =
    "# Release checklist\n\n- Check the empty state\n- Test reconnecting\n- Review the changelog\n";

fn seed(data: &Path) -> tempfile::TempDir {
    let data = data.canonicalize().unwrap();
    let path = data.join("spaces.json");
    let mut settings = Settings::load(&path).unwrap();
    let mut harbor = settings.projects[0].clone();
    harbor.profile.name = "Harbor".into();
    // A transferable checkout lives outside the host's profile.
    let checkout = tempfile::tempdir().unwrap();
    harbor.root = checkout.path().canonicalize().unwrap().join("Harbor");
    fs::create_dir(&harbor.root).unwrap();
    git(&harbor.root, &["init", "--template=", "-b", "main"]);
    fs::write(harbor.root.join("checklist.md"), "# Release checklist\n").unwrap();
    git(&harbor.root, &["add", "checklist.md"]);
    git(&harbor.root, &["commit", "-m", "Prepare the checklist"]);
    fs::write(harbor.root.join("checklist.md"), NOTES).unwrap();

    let mut atlas = harbor.clone();
    atlas.profile.name = "Atlas".into();
    atlas.theme = Theme::for_space(1);
    atlas.root = data.join("Atlas");
    for part in ["api", "web"] {
        let folder = atlas.root.join(part);
        fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "--template=", "-b", "main"]);
        fs::write(folder.join("README.md"), format!("# Atlas {part}\n")).unwrap();
    }

    let history = History::new(data);
    let now = millis(SystemTime::now());
    let conversations = [
        (
            &harbor.root,
            "Review the release checklist",
            "What should we check before the release?",
            "Start with the **empty state** and test a reconnect.\n\n\
             1. Open a fresh project.\n2. Disconnect and reopen the window.\n\
             3. Confirm the draft is still there.\n\n\
             I also added a changelog review to `checklist.md`.",
        ),
        (
            &atlas.root,
            "Trace the request path",
            "Which components handle a request?",
            "The web client calls the API. Each folder has its own repository.",
        ),
        (
            &harbor.root,
            "Preserve drafts",
            "What happens offline?",
            "The draft stays in local storage until you reconnect.",
        ),
    ];
    for (index, (root, title, prompt, answer)) in conversations.into_iter().enumerate() {
        let mut record = Record::new(root.clone());
        record.title = title.into();
        record.session.import_exchange(prompt.into(), answer.into());
        record.updated_ms = now - index as u64 * 60_000;
        if index == 0 {
            let mut meta = serde_json::to_value(&record).unwrap();
            meta["history_off"] = false.into();
            let mut opted_in: Record = serde_json::from_value(meta).unwrap();
            opted_in.session = record.session;
            record = opted_in;
        }
        history.save(&record).unwrap();
    }
    settings.projects = vec![harbor, atlas];
    settings.save(&path).unwrap();
    checkout
}

/// Leave the window at its normal size for the next interaction. A screenshot
/// alone can miss a control pushed just beyond a clipped edge.
fn pair(
    renderer: &mut HeadlessAppContext,
    view: &mut VisualTestContext,
    screen: &str,
    controls: &[&'static str],
) {
    let window = view.update(|window, _| window.window_handle());
    for (label, (width, height)) in [("narrow", NARROW), ("normal", NORMAL)] {
        view.simulate_resize(size(px(width), px(height)));
        view.run_until_parked();
        let settings = view.debug_bounds("settings-panel");
        if settings.is_some() {
            view.dispatch_action(ToStart);
        }
        let name = format!("{screen}-{label}");
        capture(renderer, window, name.clone());
        // The workflow definition is longer than a compact window. Check
        // that its final controls can be brought into view by scrolling.
        if let Some(panel) = settings
            && controls.iter().any(|control| {
                view.debug_bounds(control)
                    .is_some_and(|b| b.bottom() > panel.bottom())
            })
        {
            view.dispatch_action(ToEnd);
        }
        for &control in controls {
            let bounds = view
                .debug_bounds(control)
                .unwrap_or_else(|| panic!("{name} is missing {control}"));
            assert!(
                bounds.size.width > px(0.)
                    && bounds.size.height > px(0.)
                    && bounds.left() >= px(0.)
                    && bounds.right() <= px(width)
                    && bounds.top() >= px(0.)
                    && bounds.bottom() <= px(height),
                "{name} clips {control} at {bounds:?}"
            );
        }
    }
}

fn inbox(renderer: &mut HeadlessAppContext, shell: &Entity<Shell>, view: &mut VisualTestContext) {
    let title = |view: &VisualTestContext| {
        selected(shell, view).read_with(view, |chat, _| chat.summary().title.into_owned())
    };
    until(view, |view| title(view) == "Review the release checklist");
    pair(
        renderer,
        view,
        "workspace",
        &["sidebar", "card", "all-projects", "send"],
    );
    let sidebar = view.debug_bounds("sidebar").unwrap();
    assert!(sidebar.right() <= view.debug_bounds("card").unwrap().left());
    click(view, "all-projects");
    until(view, |view| view.debug_bounds("inbox-thread-1-0").is_some());
    pair(
        renderer,
        view,
        "inbox",
        &["inbox-thread-0-0", "inbox-thread-1-0"],
    );
    click(view, "inbox-thread-1-0");
    assert_eq!(title(view), "Trace the request path");

    view.dispatch_action(OpenRepositories);
    until(view, |view| view.debug_bounds("repo-review-1").is_some());
    pair(
        renderer,
        view,
        "repositories",
        &["repo-review-0", "repo-review-1"],
    );
    click(view, "repo-worktree-settings");
    assert!(view.debug_bounds("repo-worktrees-back").is_some());
    click(view, "done");
    click(view, "inbox-thread-0-0");
    assert_eq!(title(view), "Review the release checklist");
    click(view, "all-projects");
    assert!(view.debug_bounds("inbox").is_none());
}

fn board(renderer: &mut HeadlessAppContext, shell: &Entity<Shell>, view: &mut VisualTestContext) {
    let mut timeline = script(shell, view, 0);
    timeline.now = millis(SystemTime::now()) - 300_000;
    timeline.add(By::User, posted("Prepare the release checklist.", false));
    timeline.add(By::Main, posted("I will review the reconnect flow.", false));
    timeline.assign("builder", "Check that reconnecting keeps the draft");
    hear(shell, view, [timeline.board()]);
    view.dispatch_action(OpenBoard);
    pair(renderer, view, "board", &["task-card-3", "board-composer"]);
    click(view, "task-card-3");
    assert!(view.debug_bounds("task-prompt").is_some());
    click(view, "task-back");
    assert!(view.debug_bounds("main-chat").is_some());
    view.dispatch_action(OpenBoard);
    assert!(view.debug_bounds("main-chat").is_none());
}

fn automation(
    renderer: &mut HeadlessAppContext,
    shell: &Entity<Shell>,
    view: &mut VisualTestContext,
) {
    view.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            let space = &shell.spaces[shell.active];
            let proposal = Spec {
                title: "Release review".into(),
                prompt: "Summarize open release checks and flag regressions.".into(),
                project: space_id(&space.project.root),
                model: space.project.profile.model.clone(),
                schedule: Schedule::Interval { minutes: 1440 },
                destination: Destination::Thread {
                    thread: space.threads[space.selected].read(cx).id().to_owned(),
                },
            };
            shell.propose_schedule(proposal, window, cx).unwrap();
        });
    });
    view.run_until_parked();
    click(view, "schedule-Time of day");
    click(view, "schedule-Sun");
    click(view, "schedule-Sat");
    pair(
        renderer,
        view,
        "schedules",
        &["schedule-Mon", "schedule-Fri"],
    );
    click(view, "schedule-discard");
    assert!(view.debug_bounds("schedule-new").is_some());
    assert!(view.debug_bounds("schedule-save").is_none());
    view.dispatch_action(OpenWorkflows);
    until(view, |view| view.debug_bounds("workflow-empty").is_some());
    click(view, "workflow-new");
    pair(
        renderer,
        view,
        "workflows",
        &["workflow-discard", "workflow-save"],
    );
    click(view, "workflow-discard");
    assert!(view.debug_bounds("workflow-empty").is_some());
    click(view, "done");
}

fn integrations(
    renderer: &mut HeadlessAppContext,
    shell: &Entity<Shell>,
    view: &mut VisualTestContext,
) {
    // No server is started, no device is leased and the project has no tracker.
    for (panel, name, control) in [
        (
            Panel::LocalServer,
            "sharing",
            "local-server-frontend-choose",
        ),
        (Panel::Devices, "devices", "device-pool-find"),
    ] {
        view.update(|window, cx| shell.update(cx, |s, cx| s.open_panel(panel, window, cx)));
        until(view, |view| view.debug_bounds(control).is_some());
        pair(renderer, view, name, &[control]);
        click(view, "done");
    }
    view.update(|window, cx| shell.update(cx, |s, cx| s.show_issues(window, cx)));
    until(view, |view| view.debug_bounds("issues-error").is_some());
    click(view, "issue-tracker");
    until(view, |view| view.debug_bounds("tracker-token").is_some());
    pair(
        renderer,
        view,
        "trackers",
        &["tracker-connect", "tracker-cancel"],
    );
    click(view, "tracker-servers");
    until(view, |view| {
        view.debug_bounds("bitbucket-data-center").is_some()
    });
    pair(
        renderer,
        view,
        "tracker-servers",
        &[
            "jira-data-center",
            "bitbucket-data-center",
            "tracker-connect",
            "tracker-cancel",
        ],
    );
    click(view, "tracker-cancel");
    click(view, "done");
}

fn moving(renderer: &mut HeadlessAppContext, shell: &Entity<Shell>, view: &mut VisualTestContext) {
    view.update(|window, cx| shell.update(cx, |s, cx| s.open_moves(window, cx)));
    until(view, |view| view.debug_bounds("move-export").is_some());
    pair(
        renderer,
        view,
        "move",
        &["move-export", "move-send", "move-import"],
    );
    let (host, thread, file) = shell.read_with(view, |s, cx| {
        let space = &s.spaces[s.active];
        (
            s.host.share_address().unwrap(),
            space.threads[space.selected].read(cx).id().to_owned(),
            space
                .project
                .root
                .with_file_name("review-the-release-checklist.globe-move"),
        )
    });
    let preview = desktop::prepare_export(host, thread, file.clone()).unwrap();
    view.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let job = s.move_job(Way::Export, cx).unwrap();
            s.prepared(job, Ok(preview), cx);
        })
    });
    view.run_until_parked();
    pair(
        renderer,
        view,
        "move-review",
        &["move-cancel", "move-confirm"],
    );
    click(view, "move-cancel");
    assert!(!file.exists());
    assert!(view.debug_bounds("move-confirm").is_none());
    assert!(view.debug_bounds("move-export").is_some());
    click(view, "done");
}

fn editor(renderer: &mut HeadlessAppContext, shell: &Entity<Shell>, view: &mut VisualTestContext) {
    let file = shell.read_with(view, |s, _| {
        s.spaces[s.active].project.root.join("checklist.md")
    });
    click(view, "files");
    until(view, |view| view.debug_bounds("explorer-row-0").is_some());
    click(view, "explorer-row-0");
    until(view, |view| {
        view.debug_bounds("explorer-edit-here").is_some()
    });
    click(view, "explorer-edit-here");
    until(view, |view| view.debug_bounds("file-save").is_some());
    pair(
        renderer,
        view,
        "editor",
        &["workspace-editor", "file-save", "file-done"],
    );
    assert!(view.debug_bounds("file-error").is_none());
    click(view, "file-done");
    assert!(view.debug_bounds("explorer-preview").is_some());
    assert_eq!(fs::read_to_string(file).unwrap(), NOTES);
    click(view, "tool-back");
    until(view, |view| view.debug_bounds("explorer").is_none());
}

fn comparison(
    renderer: &mut HeadlessAppContext,
    shell: &Entity<Shell>,
    view: &mut VisualTestContext,
) {
    click(view, "new-thread");
    if view.debug_bounds("new-thread-project").is_some() {
        view.simulate_input("harbor");
        view.simulate_keystrokes("enter");
    }
    until(view, |view| view.debug_bounds("compare-models").is_some());
    let prompt = "Compare two ways to preserve a draft on reconnect.";
    view.simulate_input(prompt);
    click(view, "compare-models");
    until(view, |view| view.debug_bounds("comparison-base").is_some());
    click(view, "compare-right");
    pair(renderer, view, "model", &["model-picker"]);
    view.simulate_input("astra");
    assert!(view.debug_bounds("model-gpt-6.3-astra").is_some());
    view.simulate_keystrokes("enter");
    assert!(view.debug_bounds("model-picker").is_none());
    assert!(view.debug_bounds("send").is_none());
    pair(
        renderer,
        view,
        "comparison",
        &["comparison-base", "compare-start", "compare-cancel"],
    );
    click(view, "compare-cancel");
    assert!(view.debug_bounds("send").is_some());
    selected(shell, view).read_with(view, |chat, cx| {
        assert_eq!(chat.typed(cx), prompt);
        assert!(chat.turns().is_empty());
    });
}

#[test]
#[ignore = "scripts/capture-workspace.sh supplies an isolated home and output directory"]
fn workspace_windows() {
    let served = Served::new();
    let archive = served.engine.archive().unwrap();
    let _checkout = seed(archive.root());
    served.engine.enable_schedules();
    served.engine.enable_workflows();

    // VisualTestContext supplies GPUI's input and selector APIs. Give it the
    // renderer's app and executors so it drives the very window we capture.
    let mut renderer = platform();
    let mut input = TestAppContext::single();
    input.app = renderer.app.clone();
    input.background_executor = renderer.background_executor.clone();
    input.foreground_executor = renderer.foreground_executor.clone();
    let (shell, view) = served.open(&mut input);
    view.update(|_, cx| cx.set_reduce_motion(true));
    inbox(&mut renderer, &shell, view);
    integrations(&mut renderer, &shell, view);
    moving(&mut renderer, &shell, view);
    board(&mut renderer, &shell, view);
    automation(&mut renderer, &shell, view);
    editor(&mut renderer, &shell, view);
    comparison(&mut renderer, &shell, view);
    view.update(|_, cx| shell.update(cx, |s, cx| s.shutdown(cx)));
    input.quit();
}
