//! The changes of a thread on another computer.
use super::*;
use std::fs;

/// What the screen with the changes says, or nothing while it is closed.
fn says(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    read(shell, cx, |chat, cx| chat.review_text(cx)).unwrap_or_default()
}

#[track_caller]
fn wait_for(shell: &Entity<Shell>, cx: &mut VisualTestContext, words: &str) {
    until(cx, |cx| says(shell, cx).contains(words));
}

/// A computer with one thread, which has changed two files in its worktree.
fn changed() -> (There, std::path::PathBuf) {
    let there = There::new(&replay(TEXT, &[]));
    let project = there.computer.project();
    computer::git(&project, &["init", "-b", "main"]);
    computer::git(&project, &["commit", "--allow-empty", "-m", "Base"]);
    let mut record = Record::new(project);
    record.session.import_exchange("Hi".into(), "Hello".into());
    let (_, root) = there.computer.branched(record);
    fs::write(root.join("one.txt"), "First.\n").unwrap();
    fs::write(root.join("two.txt"), "Second.\n").unwrap();
    (there, root)
}

#[gpui::test]
fn what_an_agent_changed_there_is_only_read_here(cx: &mut TestAppContext) {
    let (there, root) = changed();
    let desk = Desk::new([("laptop", there)]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| shows(cx, "git-changes"));
    click(cx, "git-changes");
    wait_for(&shell, cx, "+First.");
    let list = "> A Unstaged one.txt\nA Unstaged two.txt\n";
    assert!(says(&shell, cx).starts_with(list), "{}", says(&shell, cx));
    for button in [
        "git-stage",
        "git-unstage",
        "git-discard",
        "git-commit",
        "git-merge",
        "git-push",
    ] {
        assert!(!shows(cx, button), "{button}");
    }
    click(cx, "git-file-1");
    wait_for(&shell, cx, "+Second.");

    // The chosen file stays chosen in a new list.
    fs::write(root.join("about.txt"), "Before the others.\n").unwrap();
    fs::write(root.join("two.txt"), "Another.\n").unwrap();
    click(cx, "git-refresh");
    wait_for(&shell, cx, "+Another.");
    assert!(says(&shell, cx).contains("> A Unstaged two.txt"));

    // What was read stays without a connection, and the rest comes by itself.
    let road = &desk.there["laptop"].road;
    road.close();
    until(cx, |cx| shows(cx, "git-away"));
    click(cx, "git-refresh");
    wait_for(&shell, cx, "laptop can’t be reached.");
    assert!(says(&shell, cx).contains("+Another."));
    click(cx, "git-file-0");
    until(cx, |cx| !says(&shell, cx).contains("+Another."));
    wait_for(&shell, cx, "laptop can’t be reached.");
    road.open();
    cx.update(|_, cx| {
        shell.update(cx, |shell, cx| {
            let computer = &shell.others.computers[0];
            computer.update(cx, |computer, cx| computer.try_again(cx));
        });
    });
    wait_for(&shell, cx, "+Before the others.");
    assert!(!shows(cx, "git-away"));

    click(cx, "git-back");
    assert!(shows(cx, "composer"));
}

/// The screen with the changes of a computer that says what the test wants.
fn puppet<'a>(
    desk: &Desk,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, road::End, Value, &'a mut VisualTestContext) {
    let (shell, cx) = desk.open(cx);
    let end = desk.puppet(&shell, cx);
    end.greet_as(&["changes"], &["a"]);
    until(cx, |cx| spaces(&shell, cx).len() == 2);
    go(&shell, cx, 1);
    end.show("done");
    until(cx, |cx| shows(cx, "git-changes"));
    click(cx, "git-changes");
    let asked = end.asked("list_changes");
    (shell, end, asked, cx)
}

/// The next question with this `op`. The window has to run on to ask it.
fn asked(cx: &mut VisualTestContext, end: &road::End, op: &str) -> Value {
    let found = RefCell::new(None);
    until(cx, |_| {
        while let Ok(text) = end.incoming.try_recv() {
            let message: Value = serde_json::from_str(&text).unwrap();
            if message["op"] == op {
                *found.borrow_mut() = Some(message);
                return true;
            }
        }
        false
    });
    found.take().unwrap()
}

fn list(files: &[&str], total: usize) -> Value {
    let file =
        |path: &&str| json!({"id": path, "path": path, "area": "working", "kind": "modified"});
    json!({"kind": "change_list", "files": files.iter().map(file).collect::<Vec<_>>(), "total": total})
}

fn diff(text: &str) -> Value {
    let text = if text.starts_with('+') {
        format!("@@ -0,0 +1,{} @@\n{text}", text.lines().count())
    } else {
        text.to_owned()
    };
    json!({"kind": "change_diff", "diff": text})
}

fn refuse(end: &road::End, asked: &Value, code: &str, message: &str) {
    end.say(&json!({"type": "reply", "id": asked["id"],
        "error": {"code": code, "message": message}}));
}

#[gpui::test]
fn a_diff_hides_nothing_and_says_what_is_missing(cx: &mut TestAppContext) {
    let desk = Desk::new([]);
    let (shell, end, first, cx) = puppet(&desk, cx);
    end.reply(&first, list(&["a.rs", "b.png", "c.rs", "d.rs"], 1234));
    let read = asked(cx, &end, "read_change");
    assert_eq!(read["change"], "a.rs");
    let long = "x".repeat(5000);
    let text = format!("@@ -0,0 +1,2 @@\n+if a {{ \u{202e} }}\u{1b}[2K\u{200b}\r\u{0}\n+{long}\n");
    let mut cut = diff(&text);
    cut["cut"] = true.into();
    end.reply(&read, cut);
    wait_for(&shell, cx, "only the first part");
    let said = says(&shell, cx);
    let line = "+if a { \\u{202e} }\\u{1b}[2K\\u{200b}\\r\\u{0}";
    assert!(said.contains(line), "{said}");
    assert!(said.lines().all(|line| line.len() <= 2049));
    assert!(shows(cx, "git-note") && shows(cx, "git-more-files"));

    click(cx, "git-file-1");
    let mut binary = diff("");
    binary["binary"] = true.into();
    end.reply(&asked(cx, &end, "read_change"), binary);
    wait_for(&shell, cx, "This is a binary file.");

    for (file, code, words) in [
        ("git-file-2", "not_found", "This change is gone"),
        ("git-file-3", "busy", "laptop is busy with other changes."),
        ("git-file-2", "failed", "Git said no."),
    ] {
        click(cx, file);
        refuse(
            &end,
            &asked(cx, &end, "read_change"),
            code,
            "Git \u{202e}said no.",
        );
        wait_for(&shell, cx, words);
    }
    click(cx, "git-refresh");
    refuse(&end, &asked(cx, &end, "list_changes"), "not_found", "Gone.");
    wait_for(&shell, cx, "laptop no longer has this thread.");
    assert!(shows(cx, "git-error"));
}

#[gpui::test]
fn the_answer_to_the_last_question_wins(cx: &mut TestAppContext) {
    let desk = Desk::new([]);
    let (shell, end, first, cx) = puppet(&desk, cx);
    end.reply(&first, list(&["a.rs", "b.rs", "c.rs"], 3));
    end.reply(&asked(cx, &end, "read_change"), diff("+First.\n"));
    wait_for(&shell, cx, "+First.");
    // Nobody waits for an answer before they choose something else.
    click(cx, "git-file-1");
    let slow = asked(cx, &end, "read_change");
    assert!(says(&shell, cx).contains("> M Unstaged b.rs"));
    assert!(says(&shell, cx).contains("Loading…"));
    click(cx, "git-file-2");
    let last = asked(cx, &end, "read_change");
    assert_eq!(
        (&slow["change"], &last["change"]),
        (&json!("b.rs"), &json!("c.rs"))
    );
    end.reply(&last, diff("+Third.\n"));
    wait_for(&shell, cx, "+Third.");
    end.reply(&slow, diff("+Second.\n"));
    // One more round, so that the late answer is here.
    click(cx, "git-file-0");
    end.reply(&asked(cx, &end, "read_change"), diff("+First again.\n"));
    until(cx, |cx| {
        let said = says(&shell, cx);
        assert!(!said.contains("Second."), "{said}");
        said.contains("+First again.")
    });
}
