use super::{Fields, Step, Way, desktop, file_name};
use crate::{
    chat::tests::worktrees::git,
    history::{History, Record},
    shell::{
        Page, Shell,
        host::tests::{Served, until},
        reading::ToEnd,
        tests::click,
    },
    spaces::{Project, Settings},
};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use gpui_component::input::InputState;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
    time::Duration,
};

/// Answers like a receiving `globe`, with the fingerprint of what arrived,
/// and keeps the arguments and the bytes beside itself.
const RECEIVER: &str = r#"#!/bin/sh
set -eu
base="${0%/*}"
printf '%s\n' "$@" > "$base/arguments"
cat > "$base/payload"
if [ -x /usr/bin/sha256sum ]; then sum=$(/usr/bin/sha256sum < "$base/payload"); else sum=$(/usr/bin/shasum -a 256 < "$base/payload"); fi
printf 'received %s\n' "${sum%% *}"
"#;

fn open(shell: &Entity<Shell>, view: &mut VisualTestContext) {
    view.update(|window, cx| shell.update(cx, |s, cx| s.open_moves(window, cx)));
    view.run_until_parked();
}

fn prepare(shell: &Entity<Shell>, view: &mut VisualTestContext, way: Way, text: &str) {
    view.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let job = s.move_job(way, cx).expect("a current conversation");
            s.prepared(job, Ok(desktop::sample(text.into())), cx);
        })
    });
    view.run_until_parked();
}

/// Saves `projects` and an idle conversation in the first, with history sharing on.
fn seed(served: &Served, projects: &[&Path]) -> String {
    let archive = served.engine.archive().unwrap();
    let path = archive.root().join("spaces.json");
    let mut settings = Settings::load(&path).unwrap();
    let template = settings.projects[0].clone();
    settings.projects = projects
        .iter()
        .map(|root| Project {
            root: root.to_path_buf(),
            ..template.clone()
        })
        .collect();
    settings.save(&path).unwrap();
    let mut record = Record::new(projects[0].to_path_buf());
    record.title = "A real move".into();
    record
        .session
        .import_exchange("What changed?".into(), "An edit to note.txt".into());
    let mut meta = serde_json::to_value(&record).unwrap();
    meta["history_off"] = false.into();
    let mut restored: Record = serde_json::from_value(meta).unwrap();
    restored.session = record.session;
    let thread = restored.id.clone();
    History::new(archive.root().to_owned())
        .save(&restored)
        .unwrap();
    thread
}

/// A repository with one commit, and a clone of it with an edit nobody saved.
fn repositories(root: &Path, origin: &str, clone: &str) {
    let origin = root.join(origin);
    fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--template=", "-b", "main"]);
    fs::write(origin.join("note.txt"), "base\n").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-qm", "Base"]);
    git(root, &["clone", "-q", origin.to_str().unwrap(), clone]);
    fs::write(root.join(clone).join("note.txt"), "for review\n").unwrap();
}

fn fill(
    shell: &Entity<Shell>,
    view: &mut VisualTestContext,
    field: impl Fn(&Fields) -> Entity<InputState>,
    text: &str,
) {
    view.update(|window, cx| {
        let input = field(shell.read(cx).moves.fields.as_ref().unwrap());
        input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    });
}

fn failure(shell: &Entity<Shell>, view: &VisualTestContext) -> Option<String> {
    shell.read_with(view, |s, _| match &s.moves.step {
        Step::Failed(error) => Some(error.clone()),
        _ => None,
    })
}

fn tree(view: &mut VisualTestContext) -> String {
    view.update(|window, _| window.debug_a11y_tree_json().unwrap())
}

fn reviewing(shell: &Entity<Shell>, view: &VisualTestContext) -> Option<usize> {
    shell.read_with(view, |s, _| match &s.moves.step {
        Step::Review(review) => Some(review.job.serial),
        _ => None,
    })
}

fn long_review() -> String {
    let messages: String = (1..=90)
        .map(|n| format!("You: check step {n}\nAssistant: step {n} passes\n"))
        .collect();
    format!(
        "Export Release checklist to a new move file\n\nMessages\n{messages}\nRisks\nThe file is not encrypted. Last line of the review."
    )
}

#[test]
fn a_suggested_file_name_never_leaves_the_chosen_folder() {
    assert_eq!(
        file_name("Fix: the /docs/index link!"),
        "fix-the-docs-index-link.globe-move"
    );
    for title in [
        "",
        "../..",
        " / ",
        "passwd: local example",
        "secret\u{202e}name",
    ] {
        assert_eq!(file_name(title), "conversation.globe-move");
    }
    assert!(file_name(&"a".repeat(300)).len() <= 48 + ".globe-move".len());
}

#[gpui::test]
fn only_a_fully_read_review_of_the_same_conversation_can_be_confirmed(cx: &mut TestAppContext) {
    let served = Served::new();
    let (shell, view) = served.open(cx);
    view.simulate_accessibility_activation();
    view.simulate_resize(size(px(1140.), px(1200.)));
    open(&shell, view);
    for control in ["move-export", "move-import"] {
        assert!(view.debug_bounds(control).is_some(), "{control}");
    }

    // A newer check replaces an older one, whose result is dropped.
    let (old, new) = view.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let old = s.move_job(Way::Export, cx).unwrap();
            (old, s.move_job(Way::Export, cx).unwrap())
        })
    });
    view.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.prepared(old, Ok(desktop::sample("Outdated preview".into())), cx);
            assert!(!matches!(s.moves.step, Step::Review(_)));
            s.prepared(new, Ok(desktop::sample(long_review())), cx);
        })
    });
    view.run_until_parked();
    let text = tree(view);
    for line in [
        "Export Release checklist",
        "You: check step 45",
        "Last line of the review.",
        "Write move file",
    ] {
        assert!(text.contains(line), "missing {line}");
    }
    assert!(!text.contains("Outdated preview"));

    // Nothing is confirmed before the end of the text has been on screen.
    let serial = reviewing(&shell, view).unwrap();
    view.executor().advance_clock(Duration::from_secs(1));
    view.update(|window, cx| shell.update(cx, |s, cx| s.confirm_move(serial, window, cx)));
    assert_eq!(reviewing(&shell, view), Some(serial));
    view.dispatch_action(ToEnd);
    view.update(|window, cx| window.simulate_next_frame(cx));
    view.run_until_parked();
    click(view, "move-confirm");
    // A second press of the same review finds nothing left to confirm.
    view.update(|window, cx| shell.update(cx, |s, cx| s.confirm_move(serial, window, cx)));
    until(view, |view| view.debug_bounds("move-done").is_some());
    assert!(view.debug_bounds("move-confirm").is_none());

    // The receipt outlives the panel until it is dismissed.
    let receipt = shell.read_with(view, |s, _| match &s.moves.step {
        Step::Done(Way::Export, receipt) => receipt.text.clone(),
        _ => panic!("expected an export receipt"),
    });
    click(view, "move-copy");
    assert_eq!(
        view.read_from_clipboard().unwrap().text().as_deref(),
        Some(receipt.as_str())
    );
    click(view, "done");
    open(&shell, view);
    assert!(view.debug_bounds("move-done").is_some());
    click(view, "move-done");
    assert!(view.debug_bounds("move-export").is_some());

    // A review of a conversation that left the front never shows.
    let job = view.update(|_, cx| shell.update(cx, |s, cx| s.move_job(Way::Export, cx).unwrap()));
    view.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let active = s.active;
            s.spaces[active].page = Page::Graph;
            s.prepared(job, Ok(desktop::sample("Moved away".into())), cx);
            s.spaces[active].page = Page::Chat;
        })
    });
    view.run_until_parked();
    assert!(reviewing(&shell, view).is_none());
    assert!(tree(view).contains("Nothing was written"));
    open(&shell, view);
    assert!(view.debug_bounds("move-export").is_some());
}

#[gpui::test]
fn closing_or_cancelling_ends_a_review_and_a_pending_check(cx: &mut TestAppContext) {
    let served = Served::new();
    let (shell, view) = served.open(cx);
    view.simulate_accessibility_activation();
    view.simulate_resize(size(px(1140.), px(1200.)));
    open(&shell, view);

    prepare(
        &shell,
        view,
        Way::Import,
        "Import into the project\n\nNo agent starts.",
    );
    assert!(tree(view).contains("Import conversation"));
    // The first frame showed the whole text. A press still waits a moment.
    click(view, "move-confirm");
    assert!(reviewing(&shell, view).is_some());
    click(view, "move-cancel");
    assert!(reviewing(&shell, view).is_none());
    assert!(view.debug_bounds("move-import").is_some());

    prepare(&shell, view, Way::Import, "Import into the project");
    view.simulate_keystrokes("escape");
    shell.read_with(view, |s, _| assert!(s.panel.is_none()));
    open(&shell, view);
    assert!(reviewing(&shell, view).is_none());

    // A check that finishes after the panel closed shows nothing.
    let job = view.update(|_, cx| shell.update(cx, |s, cx| s.move_job(Way::Import, cx).unwrap()));
    click(view, "done");
    view.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.prepared(job, Ok(desktop::sample("Too late".into())), cx)
        })
    });
    open(&shell, view);
    assert!(reviewing(&shell, view).is_none());
    assert!(!tree(view).contains("Too late"));

    // Choosing a file holds off a second choice, and leaving drops it.
    click(view, "move-import");
    assert!(view.did_prompt_for_paths());
    shell.read_with(view, |s, _| {
        assert!(matches!(s.moves.step, Step::Busy { .. }))
    });
    assert!(view.update(|_, cx| shell.update(cx, |s, cx| s.move_job(Way::Import, cx).is_none())));
    view.simulate_keystrokes("escape");
    open(&shell, view);
    shell.read_with(view, |s, _| assert!(matches!(s.moves.step, Step::Ready)));
}

#[gpui::test]
fn both_file_pickers_move_a_real_conversation_without_changing_either_checkout(
    cx: &mut TestAppContext,
) {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().canonicalize().unwrap();
    repositories(&root, "receiver", "source");
    let (source, destination) = (root.join("source"), root.join("receiver"));
    let served = Served::new();
    let thread = seed(&served, &[source.as_path(), destination.as_path()]);

    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1200.)));
    view.simulate_accessibility_activation();
    let show = |view: &mut VisualTestContext, folder: &std::path::Path| {
        let chat = shell.read_with(view, |s, _| {
            let space = s
                .spaces
                .iter()
                .find(|space| space.project.root == folder)
                .unwrap();
            space.threads[space.selected].clone()
        });
        view.update(|window, cx| shell.update(cx, |s, cx| s.open_thread(&chat, window, cx)));
        view.run_until_parked();
        open(&shell, view);
    };
    let wait = |view: &mut VisualTestContext, selector: &'static str| {
        until(view, |view| {
            shell.read_with(view, |s, _| {
                if let Step::Failed(error) = &s.moves.step {
                    panic!("Move failed before {selector}: {error}");
                }
            });
            view.debug_bounds(selector).is_some()
        });
    };
    let approve = |view: &mut VisualTestContext| {
        view.executor().advance_clock(Duration::from_secs(1));
        view.dispatch_action(ToEnd);
        view.update(|window, cx| window.simulate_next_frame(cx));
        view.run_until_parked();
        click(view, "move-confirm");
        wait(view, "move-done");
    };

    let file = root.join("take.globe-move");
    until(view, |_| served.engine.thread(&thread).is_some());
    show(view, &source);
    click(view, "move-export");
    view.simulate_new_path_selection(|_| Some(file.clone()));
    wait(view, "move-confirm");
    assert!(!file.exists());
    assert!(tree(view).contains("An edit to note.txt"));
    approve(view);
    let bytes = fs::read(&file).unwrap();
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let package: globe_engine::engine::cli::moves::Package =
        serde_json::from_slice(&bytes).unwrap();
    let fingerprint = package.fingerprint().unwrap();
    assert!(tree(view).contains(&fingerprint));
    click(view, "move-done");
    click(view, "done");

    show(view, &destination);
    click(view, "move-import");
    view.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
    wait(view, "move-confirm");
    assert!(tree(view).contains(&fingerprint));
    approve(view);
    let imported = shell.read_with(view, |s, _| match &s.moves.step {
        Step::Done(Way::Import, receipt) => receipt.thread_id.clone().unwrap(),
        _ => panic!("missing import receipt"),
    });
    assert_ne!(imported, thread);
    click(view, "move-open");
    until(view, |view| {
        shell.read_with(view, |s, cx| {
            let current = &s.spaces[s.active];
            s.panel.is_none()
                && current.project.root == destination
                && current.threads[current.selected].read(cx).id() == imported
        })
    });
    assert_eq!(
        fs::read_to_string(destination.join("note.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("note.txt")).unwrap(),
        "for review\n"
    );
    let moved = served.engine.thread(&imported).unwrap();
    let checkout = moved.read(|t| t.working_directory());
    assert_ne!(checkout, destination);
    assert_eq!(
        fs::read_to_string(checkout.join("note.txt")).unwrap(),
        "for review\n"
    );
}

#[gpui::test]
fn a_bad_host_or_address_is_refused_before_anything_starts(cx: &mut TestAppContext) {
    let served = Served::new();
    let (shell, view) = served.open(cx);
    view.simulate_accessibility_activation();
    view.simulate_resize(size(px(1140.), px(1400.)));
    open(&shell, view);
    for control in ["move-send", "move-adopt"] {
        assert!(view.debug_bounds(control).is_some(), "{control}");
    }

    fill(&shell, view, |f| f.host.clone(), "-oProxyCommand=touch");
    click(view, "move-send");
    assert!(failure(&shell, view).is_some_and(|e| e.starts_with("Enter an SSH host")));
    assert!(reviewing(&shell, view).is_none());

    // A clone for a move has no saved sign-in, so only HTTPS or a local path.
    for address in ["", "git@example.invalid:team/project.git"] {
        fill(&shell, view, |f| f.address.clone(), address);
        click(view, "move-adopt");
        assert!(
            failure(&shell, view).is_some_and(|e| e.starts_with("Enter an HTTPS address")),
            "{address}"
        );
        assert!(!view.did_prompt_for_paths());
        assert!(!view.did_prompt_for_new_path());
    }
    assert!(tree(view).contains("Enter an HTTPS address"));
}

#[gpui::test]
fn a_sent_conversation_arrives_in_a_new_project_cloned_from_a_typed_address(
    cx: &mut TestAppContext,
) {
    use globe_core::runtime::Permissions;
    use globe_engine::engine::cli::moves::Package;

    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().canonicalize().unwrap();
    repositories(&root, "origin", "source");
    let (origin, source, folder) = (
        root.join("origin"),
        root.join("source"),
        root.join("adopted"),
    );
    let served = Served::new();
    let thread = seed(&served, &[source.as_path()]);
    let home = served.engine.archive().unwrap().root().to_owned();
    let program = root.join("stand-in-ssh");
    globe_testing::script(&program, RECEIVER);

    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1400.)));
    view.simulate_accessibility_activation();
    let wait = |view: &mut VisualTestContext, selector: &'static str| {
        until(view, |view| {
            if let Some(error) = failure(&shell, view) {
                panic!("Move failed before {selector}: {error}");
            }
            view.debug_bounds(selector).is_some()
        });
    };
    let approve = |view: &mut VisualTestContext, then: &'static str| {
        view.executor().advance_clock(Duration::from_secs(1));
        view.dispatch_action(ToEnd);
        view.update(|window, cx| window.simulate_next_frame(cx));
        view.run_until_parked();
        click(view, "move-confirm");
        wait(view, then);
    };
    until(view, |_| served.engine.thread(&thread).is_some());
    let chat = shell.read_with(view, |s, _| {
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    });
    view.update(|window, cx| shell.update(cx, |s, cx| s.open_thread(&chat, window, cx)));
    view.run_until_parked();
    open(&shell, view);
    view.update(|_, cx| shell.update(cx, |s, _| s.moves.ssh = Some(program.clone())));

    // The sender reviews the host along with the conversation.
    fill(&shell, view, |f| f.host.clone(), "dev@lab");
    click(view, "move-send");
    wait(view, "move-confirm");
    assert!(tree(view).contains("Receiving host dev@lab"));
    assert!(!root.join("payload").exists());
    approve(view, "move-done");
    let payload = fs::read(root.join("payload")).unwrap();
    let package: Package = serde_json::from_slice(&payload).unwrap();
    let fingerprint = package.fingerprint().unwrap();
    assert!(tree(view).contains(&fingerprint));
    let arguments = fs::read_to_string(root.join("arguments")).unwrap();
    assert!(arguments.contains("StrictHostKeyChecking=yes"));
    assert!(arguments.ends_with("--\ndev@lab\nexec globe --ssh-receive-move\n"));
    click(view, "move-done");

    // What `globe --ssh-receive-move` stores on the other computer. Here the
    // two share a profile, which the move treats as another project.
    let incoming = home.join("Incoming");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&incoming)
        .unwrap();
    let stored = incoming.join(format!("{fingerprint}.globe-move"));
    fs::write(&stored, &payload).unwrap();
    fs::set_permissions(&stored, fs::Permissions::from_mode(0o600)).unwrap();
    open(&shell, view);
    wait(view, "move-received-new-0");
    assert!(tree(view).contains(&fingerprint));

    // The person supplies the address. The package has none to offer.
    let address = origin.to_str().unwrap();
    fill(&shell, view, |f| f.address.clone(), address);
    click(view, "move-received-new-0");
    view.run_until_parked();
    assert!(view.did_prompt_for_new_path());
    view.simulate_new_path_selection(|_| Some(folder.clone()));
    wait(view, "move-confirm");
    let text = tree(view);
    assert!(text.contains(&format!("Clone from     {address}")));
    assert!(text.contains(&fingerprint));
    assert!(!folder.exists());
    let spaces = served.engine.spaces().len();
    approve(view, "move-review-import");
    assert_eq!(
        fs::read_to_string(folder.join("note.txt")).unwrap(),
        "base\n"
    );
    assert!(served.engine.spaces().iter().any(|s| s.root == folder));
    assert_eq!(served.engine.spaces().len(), spaces + 1);

    // The next step waits for the panel, and the import has its own review.
    click(view, "done");
    open(&shell, view);
    click(view, "move-review-import");
    wait(view, "move-confirm");
    shell.read_with(view, |s, _| {
        assert_eq!(s.spaces[s.active].project.root, folder);
    });
    assert!(tree(view).contains(&fingerprint));
    approve(view, "move-done");
    let imported = shell.read_with(view, |s, _| match &s.moves.step {
        Step::Done(Way::Import, receipt) => receipt.thread_id.clone().unwrap(),
        _ => panic!("missing import receipt"),
    });
    let moved = served.engine.thread(&imported).unwrap();
    assert_eq!(moved.read(|t| t.record().permissions), Permissions::Manual);
    let checkout = moved.read(|t| t.working_directory());
    assert_ne!(checkout, folder);
    assert_eq!(
        fs::read_to_string(checkout.join("note.txt")).unwrap(),
        "for review\n"
    );
    assert_eq!(
        fs::read_to_string(folder.join("note.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("note.txt")).unwrap(),
        "for review\n"
    );

    // Adding the same folder again is refused before anything downloads.
    click(view, "move-done");
    open(&shell, view);
    click(view, "move-received-new-0");
    view.run_until_parked();
    view.simulate_new_path_selection(|_| Some(folder.clone()));
    until(view, |view| failure(&shell, view).is_some());
    assert_eq!(served.engine.spaces().len(), spaces + 1);
}
