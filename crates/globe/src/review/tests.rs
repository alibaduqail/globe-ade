use super::{Body, Job, LookBack, Review, Source, patch};
use globe_core::{
    git::{self, Changes, Stop, Target, Workspace},
    process::{Leftovers, Limit, capture},
};
use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};
use gpui_component::Root;
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tempfile::{TempDir, tempdir};

impl Review {
    /// What the screen says, a line each. The chosen file has a mark.
    pub(crate) fn text(&self) -> String {
        let mut out = Vec::new();
        if let Some(snapshot) = &self.snapshot {
            for (i, row) in snapshot.files.iter().enumerate() {
                let mark = if Some(i) == snapshot.index { "> " } else { "" };
                let path = row.path.display();
                let part = match row.part {
                    super::Part::Unstaged => "Unstaged",
                    part => part.title(),
                };
                out.push(format!("{mark}{} {part} {path}", row.kind));
            }
            match &snapshot.body {
                Body::Patch(patch) | Body::Partial(patch) => {
                    if matches!(snapshot.body, Body::Partial(_)) {
                        out.push(super::elsewhere::PARTIAL.into());
                    }
                    out.extend(patch.rows.iter().map(|row| match row {
                        patch::Row::Line(line) if line.old.is_some() || line.new.is_some() => {
                            format!("{}{}", line.side.sign(), line.text)
                        }
                        patch::Row::Line(line) => line.text.to_string(),
                        patch::Row::Gap(text) | patch::Row::Note(text) => text.to_string(),
                    }));
                }
                Body::Note(why) | Body::Failed(why) => out.push(why.clone()),
                Body::Reading => out.push("Loading…".into()),
            }
        }
        if let Some(Err(why)) = &self.notice {
            out.push(why.clone());
        }
        out.join("\n")
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("/usr/bin/git");
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command
        .current_dir(dir)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let timeout = Duration::from_secs(30);
    let limit = Limit::Complete(1 << 20);
    let output =
        capture(&mut command, timeout, limit, Leftovers::Stop, |_| false).expect("run Git");
    assert!(
        output.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("Git output")
}

fn open(cx: &mut TestAppContext) -> (TempDir, Target, &mut VisualTestContext) {
    open_in(cx, |target| target.into())
}

fn open_in(
    cx: &mut TestAppContext,
    place: fn(&Target) -> Workspace,
) -> (TempDir, Target, &mut VisualTestContext) {
    let dir = tempdir().expect("scratch folder");
    let project = dir.path().join("source");
    let root = dir.path().join("thread");
    fs::create_dir(&project).expect("source");
    git(&project, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Globe"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(&project, &["config", key, value]);
    }
    fs::write(project.join("file"), "old\n").expect("seed file");
    git(&project, &["add", "file"]);
    git(&project, &["commit", "-m", "Start"]);
    git(dir.path(), &["init", "--bare", "local.git"]);
    git(&project, &["remote", "add", "origin", "../local.git"]);
    let tree = git::create(&project, &root, "globe/review", None, &Stop::default())
        .expect("linked checkout");
    let target = Target {
        project,
        root,
        tree,
    };
    let place = place(&target);
    cx.update(crate::initialize);
    let (_, view) = cx.add_window_view(move |w, cx| {
        let review = cx.new(|cx| Review::new(Source::Here(place), w, cx));
        Root::new(review, w, cx)
    });
    view.simulate_resize(size(px(440.), px(484.)));
    view.run_until_parked();
    (dir, target, view)
}

fn click(cx: &mut VisualTestContext, key: &'static str) {
    let bounds = cx
        .debug_bounds(key)
        .unwrap_or_else(|| panic!("missing {key}"));
    let card = cx.debug_bounds("git-review").expect("review");
    assert!(card.contains(&bounds.center()), "{key} {bounds:?} {card:?}");
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn review_stages_commits_then_confirms_push_and_merge(cx: &mut TestAppContext) {
    let (dir, checkout, cx) = open(cx);
    let origin = dir.path().join("local.git");
    let path = checkout.root.join("file");
    let original = checkout.project.join("file");
    assert!(cx.debug_bounds("git-empty").is_some());
    fs::write(&path, "new\n").expect("edit");
    click(cx, "git-refresh");
    let narrow = cx.debug_bounds("git-diff").expect("diff");
    assert!(narrow.top() >= cx.debug_bounds("git-file-0").expect("file").bottom());
    click(cx, "git-stage");
    assert_eq!(git(&checkout.root, &["show", ":file"]), "new\n");
    click(cx, "git-unstage");
    assert_eq!(git(&checkout.root, &["show", ":file"]), "old\n");
    click(cx, "git-stage");
    click(cx, "git-commit-message");
    cx.simulate_input("Review changes");
    click(cx, "git-commit");
    assert_eq!(
        git(&checkout.root, &["log", "-1", "--format=%s"]),
        "Review changes\n"
    );
    assert!(cx.debug_bounds("git-stage").is_none());
    assert!(cx.debug_bounds("git-unstage").is_none());
    cx.simulate_resize(size(px(1050.), px(824.)));
    cx.run_until_parked();
    let wide = cx.debug_bounds("git-diff").expect("diff");
    assert!(wide.left() >= cx.debug_bounds("git-file-0").expect("file").right());
    let push = cx.debug_bounds("git-push").expect("push");
    click(cx, "git-push");
    assert!(
        !cx.debug_bounds("git-confirm")
            .expect("confirm")
            .contains(&push.center())
    );
    click(cx, "git-cancel");
    assert!(git(&origin, &["branch"]).is_empty());
    click(cx, "git-push");
    click(cx, "git-confirm");
    assert_eq!(git(&origin, &["show", "globe/review:file"]), "new\n");
    click(cx, "git-merge");
    assert_eq!(fs::read_to_string(&original).expect("base"), "old\n");
    click(cx, "git-confirm");
    assert_eq!(fs::read_to_string(&original).expect("merged"), "new\n");
}

/// An edit there can be the user's own, and so is the branch.
#[gpui::test]
fn in_the_project_folder_it_commits_and_leaves_the_branch_to_the_user(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open_in(cx, |target| Workspace::Project(target.project.clone()));
    let project = &checkout.project;
    fs::write(project.join("file"), "agent\n").expect("edit");
    fs::write(project.join("mine"), "by hand\n").expect("new file");
    click(cx, "git-refresh");
    assert!(cx.debug_bounds("git-merge").is_none() && cx.debug_bounds("git-push").is_none());
    click(cx, "git-stage");
    click(cx, "git-commit-message");
    cx.simulate_input("Only this");
    click(cx, "git-commit");
    assert_eq!(git(project, &["log", "-1", "--format=%s"]), "Only this\n");
    assert_eq!(git(project, &["status", "--porcelain"]), "?? mine\n");
    click(cx, "git-discard");
    assert!(project.join("mine").exists(), "it asks first");
    click(cx, "git-confirm");
    assert!(!project.join("mine").exists());
}

#[gpui::test]
fn discard_requires_the_displayed_tracked_edit(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    let file = checkout.root.join("file");
    fs::write(&file, "edit\n").expect("edit");
    fs::write(checkout.root.join("new"), "new file\n").expect("new file");
    click(cx, "git-refresh");
    click(cx, "git-file-1");
    click(cx, "git-discard");
    click(cx, "git-cancel");
    assert!(checkout.root.join("new").exists());
    click(cx, "git-discard");
    click(cx, "git-confirm");
    assert!(!checkout.root.join("new").exists());
    click(cx, "git-discard");
    click(cx, "git-cancel");
    assert_eq!(fs::read_to_string(&file).expect("kept edit"), "edit\n");
    click(cx, "git-discard");
    fs::write(&file, "newer\n").expect("concurrent edit");
    click(cx, "git-confirm");
    assert!(cx.debug_bounds("git-error").is_some());
    assert_eq!(
        fs::read_to_string(&file).expect("kept newer edit"),
        "newer\n"
    );
    click(cx, "git-discard");
    click(cx, "git-confirm");
    assert_eq!(fs::read_to_string(&file).expect("restored"), "old\n");
    assert!(cx.debug_bounds("git-discard").is_none());
}

#[gpui::test]
fn long_patches_scroll_and_binary_files_can_be_staged(cx: &mut TestAppContext) {
    use gpui::{ScrollDelta, ScrollEvent, point};
    let (_dir, checkout, cx) = open(cx);
    let path = checkout.root.join("file");
    fs::write(&path, "next\n".repeat(2000)).expect("edit");
    click(cx, "git-refresh");
    let diff = cx.debug_bounds("git-diff").expect("diff");
    assert!(cx.debug_bounds("git-line-0").is_some());
    assert!(cx.debug_bounds("git-line-1000").is_none());
    cx.simulate_event(ScrollEvent {
        position: diff.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-600.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("git-line-0").is_none());
    fs::write(path, b"\0binary").expect("binary edit");
    click(cx, "git-refresh");
    assert!(cx.debug_bounds("git-preview-note").is_some());
    click(cx, "git-stage");
    assert_eq!(git(&checkout.root, &["show", ":file"]), "\0binary");
}

#[gpui::test]
fn a_long_refusal_opens_at_its_reason_and_leaves_room_to_retry(cx: &mut TestAppContext) {
    let (dir, checkout, cx) = open(cx);
    let hooks = dir.path().join("hooks");
    fs::create_dir(&hooks).expect("hooks folder");
    globe_testing::script(
        &hooks.join("pre-commit"),
        "#!/bin/sh\ni=0; while [ $i -lt 30 ]; do echo \"checked $i\"; i=$((i+1)); done\n\
         echo 'file:3: unused import'\nexit 1\n",
    );
    let hooks = hooks.to_str().expect("path");
    git(&checkout.root, &["config", "core.hooksPath", hooks]);
    fs::write(checkout.root.join("file"), "new\n").expect("edit");
    click(cx, "git-refresh");
    click(cx, "git-stage");
    click(cx, "git-commit-message");
    cx.simulate_input("Try");
    click(cx, "git-commit");

    let card = cx.debug_bounds("git-review").expect("review");
    let notice = cx.debug_bounds("git-error").expect("reason");
    let text = cx.debug_bounds("git-error-text").expect("reason text");
    assert!(notice.size.height > px(100.), "{notice:?}");
    assert!(notice.size.height < card.size.height * 0.4, "{notice:?}");
    assert!(text.top() < notice.top(), "{text:?} {notice:?}");
    assert!(text.bottom() <= notice.bottom(), "{text:?} {notice:?}");
    let commit = cx.debug_bounds("git-commit").expect("commit");
    assert!(card.contains(&commit.center()), "{commit:?} {card:?}");
}

#[gpui::test]
fn everything_is_staged_at_once_but_never_what_was_not_shown(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    let staged = || git(&checkout.root, &["diff", "--cached", "--name-only"]);
    fs::write(checkout.root.join("file"), "shown\n").expect("edit");
    fs::write(checkout.root.join("new"), "shown\n").expect("new file");
    click(cx, "git-refresh");
    fs::write(checkout.root.join("file"), "newer\n").expect("a formatter writes");
    click(cx, "git-stage");
    assert!(cx.debug_bounds("git-error").is_some());
    assert_eq!(staged(), "");
    // The list has loaded again, and shows the newer text.
    click(cx, "git-stage-all");
    assert_eq!(staged(), "file\nnew\n");
    click(cx, "git-unstage-all");
    assert_eq!(staged(), "");

    // The same for a commit: something else was staged behind the page.
    click(cx, "git-stage-all");
    fs::write(checkout.root.join("behind"), "").expect("new file");
    git(&checkout.root, &["add", "behind"]);
    let before = git(&checkout.root, &["rev-parse", "HEAD"]);
    click(cx, "git-commit-message");
    cx.simulate_input("Two files");
    click(cx, "git-commit");
    assert!(cx.debug_bounds("git-error").is_some());
    assert_eq!(git(&checkout.root, &["rev-parse", "HEAD"]), before);
    click(cx, "git-commit");
    assert_eq!(
        git(&checkout.root, &["show", "--format=%s", "--name-only"]),
        "Two files\n\nbehind\nfile\nnew\n"
    );
}

#[gpui::test]
fn conflict_markers_are_committed_only_after_a_question(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    let markers = "<<<<<<< HEAD\none\n=======\ntwo\n>>>>>>> main\n";
    fs::write(checkout.root.join("file"), markers).expect("edit");
    git(&checkout.root, &["add", "file"]);
    let before = git(&checkout.root, &["rev-parse", "HEAD"]);
    click(cx, "git-refresh");
    click(cx, "git-commit-message");
    cx.simulate_input("Keep an example");
    click(cx, "git-commit");
    assert_eq!(git(&checkout.root, &["rev-parse", "HEAD"]), before);
    click(cx, "git-confirm");
    assert_ne!(git(&checkout.root, &["rev-parse", "HEAD"]), before);
}

/// The Git commands behind it are stopped in the tests of `globe-core`. Here
/// every job ends before the window draws again.
#[gpui::test]
fn stop_takes_the_place_of_refresh_while_git_works(cx: &mut TestAppContext) {
    let (_dir, _checkout, cx) = open(cx);
    let review = page(cx);
    assert!(cx.debug_bounds("git-stop").is_none());
    let stop = Stop::default();
    let working = super::Phase::Writing(stop.clone());
    review.update(cx, |review, cx| review.set_phase(working, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("git-refresh").is_none());
    click(cx, "git-stop");
    assert!(stop.stopped());
}

fn page(cx: &mut VisualTestContext) -> Entity<Review> {
    let root = cx.windows()[0].downcast::<Root>().expect("root");
    let review = root.read_with(cx, |root, _| root.view().clone());
    review
        .expect("window")
        .downcast::<Review>()
        .expect("review")
}

fn selected(cx: &mut VisualTestContext) -> String {
    let page = page(cx);
    page.read_with(cx, |review, cx| review.place(cx).0)
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }
}

/// A review of these new files, with the keyboard in its list.
fn list<'a>(
    cx: &'a mut TestAppContext,
    files: &[&str],
) -> (TempDir, Target, &'a mut VisualTestContext) {
    let (dir, target, cx) = open(cx);
    for file in files {
        let path = target.root.join(file);
        fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        fs::write(path, format!("{file}\n")).expect("new file");
    }
    let review = page(cx);
    cx.update(|window, cx| {
        let focus = review.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        window.activate_window();
    });
    cx.simulate_resize(size(px(1050.), px(824.)));
    click(cx, "git-refresh");
    (dir, target, cx)
}

#[gpui::test]
fn the_next_file_that_needs_the_user_is_selected(cx: &mut TestAppContext) {
    let (_dir, _checkout, cx) = list(cx, &["a", "b", "c", "d"]);
    click(cx, "git-file-1");
    assert_eq!(selected(cx), "Not staged b");
    click(cx, "git-stage");
    assert_eq!(selected(cx), "Not staged c");
    click(cx, "git-discard");
    click(cx, "git-confirm");
    assert_eq!(selected(cx), "Not staged d");
    // Nothing is below it, so the nearest one above.
    click(cx, "git-stage");
    assert_eq!(selected(cx), "Not staged a");
    // Nothing is left to do. It stays with the file.
    click(cx, "git-stage");
    assert_eq!(selected(cx), "Staged a");
    click(cx, "git-unstage");
    assert_eq!(selected(cx), "Staged b");
}

#[gpui::test]
fn a_refused_stage_stays_with_the_file(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = list(cx, &["a", "b", "c"]);
    click(cx, "git-file-1");
    fs::write(checkout.root.join("b"), "written meanwhile\n").expect("edit");
    click(cx, "git-stage");
    assert!(cx.debug_bounds("git-error").is_some());
    assert_eq!(selected(cx), "Not staged b");
    // It is gone, so the one after it.
    fs::remove_file(checkout.root.join("b")).expect("remove");
    click(cx, "git-refresh");
    assert_eq!(selected(cx), "Not staged c");
}

#[gpui::test]
fn the_keyboard_reviews_stages_and_commits(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = list(cx, &["a", "b", "c"]);
    let staged = || git(&checkout.root, &["diff", "--cached", "--name-only"]);
    press(cx, "up");
    assert_eq!(selected(cx), "Not staged a");
    press(cx, "down j down");
    assert_eq!(selected(cx), "Not staged c");
    press(cx, "k s");
    assert_eq!(staged(), "b\n");
    // A letter in the message is only a letter.
    press(cx, "c");
    cx.simulate_input("sjk");
    press(cx, "enter");
    cx.simulate_input("body");
    assert_eq!(staged(), "b\n");
    press(cx, "secondary-enter");
    let show = ["show", "--format=%B", "--name-only"];
    assert_eq!(git(&checkout.root, &show), "sjk\nbody\n\n\nb\n");
    page(cx).read_with(cx, |review, cx| assert_eq!(review.place(cx).1, ""));

    // Enter and Escape answer a question, and Escape says when nothing is left to close.
    let review = page(cx);
    let escape = |cx: &mut VisualTestContext| {
        let closed =
            cx.update(|window, cx| review.update(cx, |review, cx| review.escape(window, cx)));
        cx.run_until_parked();
        closed
    };
    click(cx, "git-file-1");
    click(cx, "git-discard");
    assert!(escape(cx));
    assert!(cx.debug_bounds("git-confirm").is_none());
    assert!(!escape(cx));
    click(cx, "git-discard");
    press(cx, "enter");
    assert!(!checkout.root.join("c").exists());
    assert!(checkout.root.join("a").exists());
}

#[gpui::test]
fn a_filter_shows_the_files_that_match_and_the_arrows_choose_among_them(cx: &mut TestAppContext) {
    let names: Vec<_> = (0..20)
        .map(|i| format!("src/module-{i:02}/main.rs"))
        .collect();
    let mut names: Vec<_> = names.iter().map(String::as_str).collect();
    names.extend(["docs/Read me.md", "docs/more.md"]);
    let (_dir, checkout, cx) = list(cx, &names);
    click(cx, "git-file-5");
    press(cx, "/");
    cx.simulate_input("DOCS m");
    press(cx, "down");
    assert_eq!(selected(cx), "Not staged docs/Read me.md");
    press(cx, "down down");
    assert_eq!(selected(cx), "Not staged docs/more.md");
    assert!(cx.debug_bounds("git-file-2").is_none());
    // One button for all stages only what the filter shows.
    click(cx, "git-stage-all");
    let staged = git(&checkout.root, &["diff", "--cached", "--name-only"]);
    assert_eq!(staged, "docs/Read me.md\ndocs/more.md\n");
    click(cx, "git-unstage-all");
    let review = page(cx);
    let closed = cx.update(|window, cx| review.update(cx, |r, cx| r.escape(window, cx)));
    assert!(closed);
    cx.run_until_parked();
    assert!(cx.debug_bounds("git-file-2").is_some());
    // The keyboard is in the list again.
    press(cx, "down");
    assert_eq!(selected(cx), "Not staged src/module-00/main.rs");
}

/// Thirteen new files, the fewest that come with a filter.
const MANY: [&str; 13] = [
    "docs/a", "docs/b", "m00", "m01", "m02", "m03", "m04", "m05", "m06", "m07", "m08", "m09", "m10",
];

#[gpui::test]
fn a_staged_file_that_the_filter_hides_is_committed_only_after_a_question(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = list(cx, &MANY);
    let count = || git(&checkout.root, &["rev-list", "--count", "HEAD"]);
    click(cx, "git-file-2");
    click(cx, "git-stage");
    press(cx, "/");
    cx.simulate_input("docs");
    cx.run_until_parked();
    // The part is still there, though it has no row now.
    assert!(cx.debug_bounds("git-staged").is_some());
    assert!(cx.debug_bounds("git-unstage-all").is_none());
    click(cx, "git-commit-message");
    cx.simulate_input("Fix the docs");
    for ask in ["button", "keys"] {
        match ask {
            "button" => click(cx, "git-commit"),
            _ => press(cx, "secondary-enter"),
        }
        assert_eq!(count(), "1\n", "{ask}");
        page(cx).read_with(cx, |review, _| match &review.phase {
            super::Phase::Confirm { question, .. } => assert_eq!(
                question,
                "The filter hides m00, which is staged. Commit it?"
            ),
            _ => panic!("no question"),
        });
        click(cx, "git-cancel");
    }
    // One that is on screen goes without a question.
    click(cx, "git-file-0");
    click(cx, "git-stage");
    click(cx, "git-commit");
    page(cx).read_with(cx, |review, _| match &review.phase {
        super::Phase::Confirm { question, .. } => assert_eq!(
            question,
            "The filter hides m00, which is staged. Commit all 2?"
        ),
        _ => panic!("no question"),
    });
    click(cx, "git-confirm");
    let show = ["show", "--format=%s", "--name-only"];
    assert_eq!(git(&checkout.root, &show), "Fix the docs\n\ndocs/a\nm00\n");

    // Eleven files are left, and the filter still hides most of them.
    assert!(cx.debug_bounds("git-filter").is_some());
    click(cx, "git-commit-message");
    cx.simulate_input("The other one");
    click(cx, "git-stage-all");
    click(cx, "git-commit");
    assert_eq!(count(), "3\n");
}

#[gpui::test]
fn a_filter_that_nothing_matches_any_more_leaves_nothing_selected(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = list(cx, &MANY);
    press(cx, "/");
    cx.simulate_input("m10");
    press(cx, "down");
    assert_eq!(selected(cx), "Not staged m10");
    click(cx, "git-discard");
    click(cx, "git-confirm");
    assert!(!checkout.root.join("m10").exists());
    assert_eq!(selected(cx), "");
    assert!(cx.debug_bounds("git-discard").is_none());
    assert!(cx.debug_bounds("git-empty").is_none());
    // Not by a key either, also after it is read again.
    click(cx, "git-refresh");
    let review = page(cx);
    cx.update(|window, cx| {
        let focus = review.read(cx).focus_handle(cx);
        focus.focus(window, cx);
    });
    press(cx, "s");
    let staged = ["diff", "--cached", "--name-only"];
    assert_eq!(git(&checkout.root, &staged), "");
    let closed = cx.update(|window, cx| review.update(cx, |r, cx| r.escape(window, cx)));
    assert!(closed);
    cx.run_until_parked();
    assert_eq!(selected(cx), "Not staged docs/a");
}

#[gpui::test]
fn a_new_conflict_comes_into_view(cx: &mut TestAppContext) {
    let names: Vec<_> = (0..60).map(|i| format!("new-{i:02}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let (_dir, checkout, cx) = list(cx, &names);
    for (root, text) in [(&checkout.project, "theirs\n"), (&checkout.root, "ours\n")] {
        fs::write(root.join("file"), text).expect("edit");
        git(root, &["commit", "-m", "Edit", "file"]);
    }
    click(cx, "git-refresh");
    for _ in 0..50 {
        press(cx, "down");
    }
    let place = selected(cx);
    assert!(cx.debug_bounds("git-unstaged").is_none(), "scrolled away");
    assert!(cx.debug_bounds("git-conflict-count").is_none());
    let merge = Command::new("/usr/bin/git")
        .args(["merge", "--quiet", "main"])
        .current_dir(&checkout.root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    assert!(!merge.expect("run Git").success(), "a conflict");
    click(cx, "git-refresh");
    assert!(cx.debug_bounds("git-conflicts").is_some());
    assert!(cx.debug_bounds("git-conflict-count").is_some());
    assert_eq!(selected(cx), place);
    // It is no news the second time.
    for _ in 0..2 {
        press(cx, "down");
    }
    click(cx, "git-refresh");
    assert!(cx.debug_bounds("git-conflicts").is_none());
    click(cx, "git-merge");
    assert!(
        cx.debug_bounds("git-confirm").is_none(),
        "it can't be merged"
    );
}

#[gpui::test]
fn a_refresh_keeps_the_place_in_a_long_file(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = list(cx, &["other"]);
    fs::write(checkout.root.join("file"), "next\n".repeat(500)).expect("edit");
    click(cx, "git-refresh");
    press(cx, "up space");
    assert_eq!(selected(cx), "Not staged file");
    assert!(cx.debug_bounds("git-line-0").is_none());
    let top = |cx: &mut VisualTestContext| {
        page(cx).read_with(cx, |review, _| review.lines.logical_scroll_top().item_ix)
    };
    let place = top(cx);
    assert!(place > 0);
    click(cx, "git-refresh");
    assert_eq!(top(cx), place);
    fs::write(checkout.root.join("file"), "next\n".repeat(501)).expect("edit");
    click(cx, "git-refresh");
    assert_eq!(top(cx), place);
    press(cx, "shift-space");
    assert!(cx.debug_bounds("git-line-0").is_some());
    press(cx, "down");
    assert_eq!(top(cx), 0);
}

#[test]
fn added_and_removed_lines_stay_apart_without_red_and_green() {
    use crate::{readable::Side, ui};
    use gpui::Rgba;
    // What someone with deuteranopia sees, after Viénot, Brettel and Mollon.
    let seen = |color: Rgba| {
        let linear = |c: f32| c.powf(2.2);
        let (r, g, b) = (linear(color.r), linear(color.g), linear(color.b));
        let yellow = 0.292_8 * r + 0.707_2 * g;
        [yellow, -0.022_3 * r + 0.022_3 * g + b].map(|c| c.max(0.).powf(1. / 2.2))
    };
    let apart = |a: Rgba, b: Rgba| {
        let (a, b) = (seen(a), seen(b));
        (a[0] - b[0]).abs() + (a[1] - b[1]).abs()
    };
    for ground in [ui::SUNKEN, ui::RAISED] {
        let on = |shade: ui::Shade| Rgba::from(ground).blend(shade.into());
        let grounds = [Side::Removed, Side::Added].map(|side| on(side.ground()));
        assert!(apart(grounds[0], grounds[1]) > 0.15, "{grounds:?}");
        let words = [ui::REMOVED_WORDS, ui::ADDED_WORDS];
        for (ground, words) in grounds.into_iter().zip(words) {
            for ink in crate::live::Ink::ALL {
                let color = ink.on_a_change().color.expect("a colour").into();
                let contrast = ui::tests::contrast(color, ground);
                assert!(contrast > 4.5, "{contrast} for {ink:?} on {ground:?}");
            }
            for ground in [ground, ground.blend(words.into())] {
                let contrast = ui::tests::contrast(ui::TEXT.into(), ground);
                assert!(contrast > 4.5, "{contrast} on {ground:?}");
            }
        }
        for side in [Side::Removed, Side::Added] {
            let contrast = ui::tests::contrast(side.ink().into(), on(side.ground()));
            assert!(contrast > 4.5, "{contrast} for {side:?}");
        }
    }
    assert!(apart(Side::Removed.ink().into(), Side::Added.ink().into()) > 0.3);
}

/// Each place has a sentence of its own, and it has to be true there.
#[gpui::test]
fn what_git_runs_by_itself_is_named_before_it_does(cx: &mut TestAppContext) {
    let (_dir, checkout, _) = open(cx);
    let write = |root: &Path| {
        fs::create_dir_all(root.join(".github/workflows")).expect("folder");
        fs::write(root.join(".github/workflows/ci.yml"), "x").expect("workflow");
        fs::write(root.join("lefthook.yml"), "x").expect("tool");
    };
    git(&checkout.project, &["config", "--unset", "core.hooksPath"]);
    let hooks = checkout.project.join(".git/hooks");
    fs::create_dir_all(&hooks).expect("folder");
    globe_testing::script(&hooks.join("pre-commit"), "#!/bin/sh\n");
    write(&checkout.root);
    git(&checkout.root, &["add", "."]);
    let copy = Workspace::Worktree(checkout.clone());
    let says = |place: &Workspace, job: fn(Arc<Changes>) -> Job| {
        let changes = git::changes(place).expect("changes");
        let question = job(Arc::new(changes)).confirmation(place, &[]);
        question.expect("a question").1
    };
    let commit = |changes| Job::Commit("Words".into(), changes);
    let said = says(&copy, commit);
    assert!(said.contains("do what lefthook.yml says"), "{said}");
    git(&checkout.root, &["commit", "-qm", "Both"]);
    let said = says(&copy, Job::Push);
    assert!(said.contains("do what lefthook.yml says"), "{said}");
    assert!(
        said.contains("GitHub can run .github/workflows/ci.yml"),
        "{said}"
    );
    let said = says(&copy, Job::Merge);
    assert!(said.contains("do what lefthook.yml says"), "{said}");
    git(&checkout.project, &["config", "core.hooksPath", "tools"]);
    fs::create_dir(checkout.root.join("tools")).expect("folder");
    fs::write(checkout.root.join("tools/pre-commit"), "x").expect("hook");
    git(&checkout.root, &["add", "."]);
    git(&checkout.root, &["commit", "-qm", "Hook"]);
    let said = says(&copy, Job::Merge);
    assert!(said.contains("Once it is in your project"), "{said}");
    git(&checkout.project, &["config", "--unset", "core.hooksPath"]);

    write(&checkout.project);
    git(&checkout.project, &["add", "."]);
    let said = says(&Workspace::Project(checkout.project), commit);
    assert!(said.contains("also with this commit"), "{said}");
}

#[gpui::test]
fn enter_alone_does_not_agree_to_a_file_that_git_runs(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open_in(cx, |target| Workspace::Project(target.project.clone()));
    let project = &checkout.project;
    git(project, &["config", "core.hooksPath", "tools"]);
    fs::write(project.join("page"), "x").expect("page");
    git(project, &["add", "page"]);
    fs::create_dir(project.join("tools")).expect("folder");
    globe_testing::script(&project.join("tools/pre-commit"), "#!/bin/sh\n");
    let head = || git(project, &["rev-parse", "HEAD"]);
    let before = head();
    click(cx, "git-refresh");
    click(cx, "git-commit-message");
    cx.simulate_input("A page");
    click(cx, "git-commit");
    press(cx, "enter");
    cx.run_until_parked();
    assert_eq!(head(), before);
    click(cx, "git-confirm");
    assert_ne!(head(), before);
}

/// Points at a line, so that its button is there, and opens the field below it.
fn comment(cx: &mut VisualTestContext, line: &'static str, button: &'static str, words: &str) {
    let bounds = cx.debug_bounds(line);
    let bounds = bounds.unwrap_or_else(|| panic!("missing {line} for {words}"));
    let place = bounds.origin + point(px(60.), px(10.));
    cx.simulate_mouse_move(place, None, Modifiers::default());
    cx.run_until_parked();
    click(cx, button);
    cx.simulate_input(words);
    cx.run_until_parked();
}

#[gpui::test]
fn comments_on_several_lines_go_into_one_message(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    cx.simulate_resize(size(px(1050.), px(824.)));
    let text = |lines: &[&str]| fs::write(checkout.root.join("file"), lines.join("\n") + "\n");
    text(&["one", "two", "three"]).expect("edit");
    fs::write(checkout.root.join("other"), "else\n").expect("new file");
    click(cx, "git-refresh");
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let heard = said.clone();
    let review = page(cx);
    cx.update(|_, cx| {
        cx.subscribe(&review, move |_, quote: &super::Quote, _| {
            heard.borrow_mut().push(quote.0.clone());
        })
        .detach();
    });

    assert!(cx.debug_bounds("git-comments").is_none());
    // The line that is gone is the first one, and then come the new ones.
    comment(cx, "git-line-1", "git-comment-on-1", "A better name");
    assert!(
        cx.debug_bounds("git-comments").is_some(),
        "it counts while it is written"
    );
    press(cx, "enter");
    assert!(cx.debug_bounds("git-comment-field").is_none());
    assert!(cx.debug_bounds("git-comment-1").is_some());
    // Keys are for the list again, and in a field they are words.
    comment(cx, "git-line-3", "git-comment-on-3", "jk s");
    // Escape comes through the chat around this page.
    let page = page(cx);
    cx.update(|window, cx| page.update(cx, |page, cx| assert!(page.escape(window, cx))));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("git-comment-2").is_some(),
        "Escape loses nothing"
    );

    // One without words is none.
    comment(cx, "git-line-0", "git-comment-on-0", " ");
    press(cx, "enter");
    assert!(cx.debug_bounds("git-comment-3").is_none());

    // The agent adds a line above, and changes another one. The first comment goes along
    // with its line. What was said about the other stays, above the text.
    text(&["zero", "one", "two", "four"]).expect("edit");
    click(cx, "git-refresh");
    let gone = cx.debug_bounds("git-comment-2").expect("kept");
    assert!(gone.bottom() <= cx.debug_bounds("git-line-0").expect("text").top());
    let here = cx.debug_bounds("git-comment-1").expect("kept");
    assert!(here.top() >= cx.debug_bounds("git-line-2").expect("its line").top());
    assert!(here.bottom() <= cx.debug_bounds("git-line-3").expect("the next").top());

    // Both can be changed, and the keys are for the field, wherever it is.
    for (button, words) in [
        ("git-comment-edit-1", ", please"),
        ("git-comment-edit-2", " cs"),
    ] {
        click(cx, button);
        assert!(cx.debug_bounds("git-comment-field").is_some());
        cx.simulate_input(words);
        press(cx, "enter");
    }
    assert_eq!(
        git(&checkout.root, &["diff", "--cached"]),
        "",
        "nothing was staged"
    );
    press(cx, "j");
    cx.run_until_parked();
    comment(cx, "git-line-0", "git-comment-on-0", "Not this");
    press(cx, "enter");
    click(cx, "git-comment-remove-3");
    assert!(cx.debug_bounds("git-comment-3").is_none());

    click(cx, "git-comments-add");
    let expected = "file:2\n> one\nA better name, please\n\n\
        file:3 (this line has changed since)\n> three\njk s cs";
    assert_eq!(*said.borrow(), [expected]);
    assert!(cx.debug_bounds("git-comments").is_none());
}

/// The agent takes the whole change back, for example.
#[gpui::test]
fn a_comment_on_a_file_that_left_the_list_is_still_there(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    cx.simulate_resize(size(px(1050.), px(824.)));
    fs::write(checkout.root.join("file"), "new\n").expect("edit");
    click(cx, "git-refresh");
    comment(cx, "git-line-1", "git-comment-on-1", "Do we need this?");
    fs::write(checkout.root.join("file"), "old\n").expect("take back");
    // The field is open while the list is read again, and the words stay in it.
    click(cx, "git-refresh");
    assert!(cx.debug_bounds("git-empty").is_some());
    assert!(cx.debug_bounds("git-comment-field").is_some());
    click(cx, "git-comment-done");
    click(cx, "git-comment-remove-1");
    assert!(cx.debug_bounds("git-comments").is_none());
}

/// Whoever stages what they have read sees the next edit alone.
#[gpui::test]
fn changes_opens_at_what_is_new_since_the_last_look(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    fs::write(checkout.root.join("a"), "one\n").expect("new file");
    fs::write(checkout.root.join("file"), "new\n").expect("edit");
    click(cx, "git-refresh");
    click(cx, "git-stage-all");
    assert_eq!(selected(cx), "Staged a");
    let again = |cx: &mut VisualTestContext| {
        let page = page(cx);
        let place = Source::Here(Workspace::Worktree(checkout.clone()));
        cx.update(|window, cx| page.update(cx, |page, cx| page.reopen(place, window, cx)));
        cx.run_until_parked();
        selected(cx)
    };
    assert_eq!(again(cx), "Staged a", "nothing is new");
    fs::write(checkout.root.join("file"), "newer\n").expect("edit");
    assert_eq!(again(cx), "Not staged file");
}

/// Whoever sent work back reads the answer first, and not all of the work again.
#[gpui::test]
fn what_came_after_the_last_message_can_be_read_alone(cx: &mut TestAppContext) {
    let (dir, checkout, cx) = open(cx);
    cx.simulate_resize(size(px(1050.), px(824.)));
    let write = |name: &str, lines: &[&str]| {
        fs::write(checkout.root.join(name), lines.join("\n") + "\n").expect("edit");
    };
    let far: Vec<_> = (0..20).map(|line| line.to_string()).collect();
    let far: Vec<_> = far.iter().map(String::as_str).collect();
    write("file", &[&["first"][..], &far].concat());
    write("other", &["else"]);
    let stores = dir.path().join("kept");
    let then = git::keep(&checkout, &stores, "thread", true, &Stop::default()).expect("kept");
    write("file", &[&["first"][..], &far, &["second"]].concat());
    click(cx, "git-refresh");
    assert!(cx.debug_bounds("git-since").is_none(), "nobody knows then");
    let earlier = |kept, said: Option<&str>| LookBack {
        kept,
        stores: stores.clone(),
        said: said.map(str::to_owned),
    };
    let page = page(cx);
    cx.update(|_, cx| {
        page.update(cx, |page, cx| {
            page.earlier = Some(earlier(then, None));
            cx.notify();
        })
    });
    cx.run_until_parked();
    // The line that is gone is the first one.
    comment(cx, "git-line-1", "git-comment-on-1", "A better name");
    press(cx, "enter");

    click(cx, "git-since");
    let files = |cx: &VisualTestContext| {
        page.read_with(cx, |page, _| {
            let snapshot = page.snapshot.as_ref().unwrap();
            let files = snapshot.files.iter();
            files.map(|f| f.lines.unwrap().added).collect::<Vec<_>>()
        })
    };
    assert_eq!(files(cx), [1]);
    // What was said about another part of the file is above its text.
    let first = cx.debug_bounds("git-comment-1").expect("in view");
    assert!(first.bottom() <= cx.debug_bounds("git-line-0").expect("text").top());
    // A row for what was left out, three lines, and the new one. Nothing here can be staged
    // or committed.
    assert!(cx.debug_bounds("git-line-4").is_some());
    assert!(cx.debug_bounds("git-line-5").is_none());
    for button in ["git-stage", "git-discard", "git-commit", "git-merge"] {
        assert!(cx.debug_bounds(button).is_none(), "{button}");
    }
    press(cx, "s");
    assert!(git(&checkout.root, &["diff", "--cached"]).is_empty());
    comment(cx, "git-line-4", "git-comment-on-4", "Why this?");
    press(cx, "enter");

    // Both comments are at their lines in the whole change, and neither line is said to be
    // another one now.
    click(cx, "git-everything");
    assert_eq!(files(cx), [22, 1]);
    assert!(cx.debug_bounds("git-comment-1").is_some());
    assert!(cx.debug_bounds("git-comment-2").is_some());
    page.read_with(cx, |page, cx| {
        let said = page.comments.said(cx).join("\n");
        assert!(!said.contains("has changed"), "{said}");
        assert!(
            said.contains("file:1") && said.contains("file:22"),
            "{said}"
        );
    });
    assert_eq!(fs::read_dir(&stores).expect("stores").count(), 1);

    // Without an answer since then, that is what it says.
    let then = git::keep(&checkout, &stores, "thread", true, &Stop::default()).expect("kept");
    cx.update(|_, cx| {
        page.update(cx, |page, _| {
            page.earlier = Some(earlier(then, Some("Fix it")))
        })
    });
    click(cx, "git-since");
    assert!(cx.debug_bounds("git-empty").is_some());
    page.read_with(cx, |page, _| assert_eq!(page.since(), "since “Fix it”"));
    click(cx, "git-everything");
    assert!(cx.debug_bounds("git-stage").is_some());
}

/// In the list, letters stage files and begin a commit.
#[gpui::test]
fn whoever_comes_back_goes_on_with_the_comment(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    cx.simulate_resize(size(px(1050.), px(824.)));
    fs::write(checkout.root.join("file"), "new\n").expect("edit");
    click(cx, "git-refresh");
    comment(cx, "git-line-1", "git-comment-on-1", "this line");
    // As the chat does it when the user returns from another thread.
    let review = page(cx);
    cx.update(|window, cx| {
        window.blur(cx);
        let focus = review.read(cx).focus_handle(cx);
        focus.focus(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_input(" should close");
    cx.run_until_parked();
    assert!(git(&checkout.root, &["diff", "--cached"]).is_empty());
    let said = review.read_with(cx, |review, cx| review.comments.said(cx).join(""));
    assert!(said.ends_with("this line should close"), "{said}");

    // Also if the agent wrote another file meanwhile, which would be selected otherwise.
    fs::write(checkout.root.join("another"), "z\n").expect("new file");
    let place: Workspace = (&checkout).into();
    let back = |cx: &mut VisualTestContext| {
        let place = place.clone();
        cx.update(|window, cx| {
            window.blur(cx);
            review.update(cx, |review, cx| {
                review.reopen(Source::Here(place), window, cx)
            });
            let focus = review.read(cx).focus_handle(cx);
            focus.focus(window, cx);
        });
        cx.run_until_parked();
    };
    back(cx);
    assert!(cx.debug_bounds("git-comment-field").is_some());
    cx.simulate_input(" at six");
    cx.run_until_parked();
    let said = review.read_with(cx, |review, cx| review.comments.said(cx).join(""));
    assert!(said.ends_with("should close at six"), "{said}");
    // Without one, the new file comes first, and the keys are for the list.
    press(cx, "enter");
    fs::write(checkout.root.join("aaa"), "z\n").expect("new file");
    back(cx);
    assert_eq!(selected(cx), "Not staged aaa");
}

/// Nothing changes on disk when somebody looks at the other view.
#[gpui::test]
fn a_comment_stays_at_its_line_while_the_views_change(cx: &mut TestAppContext) {
    let (dir, checkout, cx) = open(cx);
    cx.simulate_resize(size(px(1050.), px(824.)));
    let far = "x\n".repeat(30);
    let first = format!("fn a() {{\n    one();\n}}\n{far}");
    fs::write(checkout.root.join("file"), &first).expect("edit");
    let stores = dir.path().join("kept");
    let kept = git::keep(&checkout, &stores, "thread", true, &Stop::default()).expect("kept");
    let second = format!("{first}fn b() {{\n    two();\n}}\n");
    fs::write(checkout.root.join("file"), second).expect("edit");
    let review = page(cx);
    let said = None;
    let then = LookBack { kept, stores, said };
    cx.update(|_, cx| review.update(cx, |page, _| page.earlier = Some(then)));
    click(cx, "git-refresh");
    // The line that is gone is the first one, and this is the first closing bracket.
    comment(cx, "git-line-3", "git-comment-on-3", "Why?");
    press(cx, "enter");
    let said = |cx: &mut VisualTestContext| {
        page(cx).read_with(cx, |page, cx| page.comments.said(cx).join(""))
    };
    assert!(said(cx).starts_with("file:3\n"), "{}", said(cx));
    for view in ["git-since", "git-everything", "git-since"] {
        click(cx, view);
        assert!(said(cx).starts_with("file:3\n"), "{view} {}", said(cx));
        assert!(cx.debug_bounds("git-comment-1").is_some(), "{view}");
    }
}

/// The way to the project is the button that matters there.
#[gpui::test]
fn every_button_at_the_top_is_in_view_in_a_narrow_pane(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    for file in 0..13 {
        fs::write(checkout.root.join(format!("file-{file}")), "x\n").expect("file");
    }
    page(cx).update(cx, |page, _| page.adds = true);
    click(cx, "git-refresh");
    for width in [368., 424., 700.] {
        cx.simulate_resize(size(px(width), px(484.)));
        cx.run_until_parked();
        for button in ["git-back", "git-refresh", "git-add"] {
            let bounds = cx.debug_bounds(button).expect(button);
            assert!(
                bounds.right() <= px(width),
                "{button} {bounds:?} in {width}"
            );
        }
    }
}
