use super::{Review, Source};
use globe_core::{
    git::{self, Target},
    process::{Leftovers, Limit, capture},
};
use gpui::{AppContext, Modifiers, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tempfile::{TempDir, tempdir};

impl Review {
    /// What the screen says, a line each. The chosen file has a mark.
    pub(crate) fn text(&self) -> String {
        let mut out = Vec::new();
        if let Some(snapshot) = &self.snapshot {
            for i in 0..snapshot.files.len() {
                let row = snapshot.files.row(i).unwrap();
                let mark = if i == snapshot.index { "> " } else { "" };
                let path = row.path.display();
                out.push(format!("{mark}{} {} {path}", row.kind, row.area));
            }
            match &snapshot.patch {
                Ok(patch) => {
                    out.extend(patch.note.map(String::from));
                    out.extend(patch.rows.iter().map(|(_, text)| text.to_string()));
                }
                Err(why) => out.push(why.clone()),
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
    let output = capture(&mut command, timeout, limit, Leftovers::Stop, || false).expect("run Git");
    assert!(
        output.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("Git output")
}

fn open(cx: &mut TestAppContext) -> (TempDir, Target, &mut VisualTestContext) {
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
    let tree = git::create(&project, &root, "globe/review", None).expect("linked checkout");
    let target = Target {
        project,
        root,
        tree,
    };
    let checkout = target.clone();
    cx.update(crate::initialize);
    let (_, view) = cx.add_window_view(move |w, cx| {
        let review = cx.new(|cx| Review::new(Source::Here(checkout), w, cx));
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

#[gpui::test]
fn discard_requires_the_displayed_tracked_edit(cx: &mut TestAppContext) {
    let (_dir, checkout, cx) = open(cx);
    let file = checkout.root.join("file");
    fs::write(&file, "edit\n").expect("edit");
    fs::write(checkout.root.join("new"), "new file\n").expect("new file");
    click(cx, "git-refresh");
    click(cx, "git-file-1");
    assert!(cx.debug_bounds("git-discard").is_none());
    click(cx, "git-file-0");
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
    assert!(cx.debug_bounds("git-preview-error").is_some());
    assert!(cx.debug_bounds("git-discard").is_none());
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
