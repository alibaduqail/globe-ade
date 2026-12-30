use super::{Data, Provider, read};
use serde_json::json;
use std::{fs, path::Path, process::Command};

const SESSION: &str = "01234567-0123-4567-89ab-0123456789ab";
const CHILD: &str = "01234567-0123-4567-89ab-0123456789ac";
const OTHER: &str = "01234567-0123-4567-89ab-0123456789ad";

fn database(file: &Path, sql: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    assert!(
        Command::new("/usr/bin/sqlite3")
            .args(["-init", "/dev/null"])
            .arg(file)
            .arg(sql)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn imports_only_selected_interactive_codex_exchanges_in_order() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let root = home.join("project");
    fs::create_dir(&root).unwrap();
    let dir = home.join(".codex");
    let path = root.display();
    database(
        &dir.join("state_5.sqlite"),
        &format!(
            r#"
        CREATE TABLE projects(id, name);
        INSERT INTO projects VALUES (1,'Local name');
        CREATE TABLE project_roots(project_id, path);
        INSERT INTO project_roots VALUES (1,'{path}');
        CREATE TABLE threads(id,cwd,source,model_provider,model,title,name,is_pinned,archived,git_branch,updated_at_ms);
        INSERT INTO threads VALUES
          ('{SESSION}','{path}','vscode','openai','gpt-test','first','Edited title',1,1,'topic',123),
          ('{CHILD}','{path}','{{"subagent":{{}}}}',null,null,null,null,0,0,null,0),
          ('{OTHER}','{}','cli',null,null,null,null,0,0,null,0);
    "#,
            home.display()
        ),
    );
    database(
        &dir.join("thread_history_1.sqlite"),
        &format!(
            r#"
        CREATE TABLE thread_items(thread_id,rollout_ordinal,item_type,item_json);
        INSERT INTO thread_items VALUES
          ('{CHILD}',0,'userMessage','{{"type":"userMessage","content":[{{"type":"text","text":"child"}}]}}'),
          ('{OTHER}',0,'userMessage','{{"type":"userMessage","content":[{{"type":"text","text":"outside"}}]}}'),
          ('{SESSION}',0,'userMessage','{{"type":"userMessage","content":[{{"type":"text","text":"<environment_context>internal</environment_context>"}}]}}'),
          ('{SESSION}',4,'agentMessage','{{"type":"agentMessage","phase":"final_answer","text":"done"}}'),
          ('{SESSION}',2,'reasoning','{{"type":"reasoning","text":"private"}}'),
          ('{SESSION}',3,'agentMessage','{{"type":"agentMessage","phase":"commentary","text":"working"}}'),
          ('{SESSION}',1,'userMessage','{{"type":"userMessage","content":[{{"type":"text","text":"<in-app-browser-context>hidden</in-app-browser-context> first"}},{{"type":"image","url":"hidden"}}]}}'),
          ('{SESSION}',5,'userMessage','{{"type":"userMessage","content":[{{"type":"text","text":"second"}}]}}');
    "#
        ),
    );
    let mut data = Data::default();
    read(&home, std::slice::from_ref(&root), &mut data);
    assert!(data.errors.is_empty());
    assert_eq!(data.profiles[&root].name, "Local name");
    assert_eq!(data.threads.len(), 1);
    let t = &data.threads[0];
    assert_eq!(t.id, format!("codex:{SESSION}"));
    assert_eq!(t.title, "Edited title");
    assert!(t.archived && t.pinned);
    assert_eq!(t.branch.as_deref(), Some("topic"));
    assert_eq!(t.updated_ms, 123);
    assert_eq!(t.turns.len(), 2);
    assert_eq!(t.turns[0].prompt, "first");
    assert_eq!(t.turns[0].reply.text(), "working\n\ndone");
    let last = &t.turns[1];
    assert_eq!(last.prompt, "second");
    assert!(last.reply.text().is_empty());
    assert_eq!(last.model.provider, Provider::Codex);
    assert_eq!(last.model.id.as_deref(), Some("gpt-test"));
    assert_eq!(last.model.backend, None);
    assert_eq!(last.session.as_deref(), Some(SESSION));

    database(
        &dir.join("state_5.sqlite"),
        &format!("UPDATE threads SET source='cli' WHERE id='{CHILD}'"),
    );
    database(
        &dir.join("thread_history_1.sqlite"),
        &format!("UPDATE thread_items SET item_json='broken' WHERE thread_id='{CHILD}'"),
    );
    let mut damaged = Data::default();
    read(&home, std::slice::from_ref(&root), &mut damaged);
    assert_eq!(damaged.errors, ["Codex"]);
    assert_eq!(damaged.threads.len(), 1);
    assert_eq!(damaged.threads[0].id, format!("codex:{SESSION}"));

    data.threads[0].id = "t3:already-represented".into();
    read(&home, std::slice::from_ref(&root), &mut data);
    assert_eq!(data.threads.len(), 1);
    data.threads[0].root = home.clone();
    read(&home, &[root], &mut data);
    assert_eq!(data.threads.len(), 2);
}

#[test]
fn legacy_codex_uses_display_events_and_ignores_raw_instructions() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let dir = home.join(".codex");
    let file = dir.join("sessions/rollout.jsonl");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    database(
        &dir.join("state_5.sqlite"),
        &format!(
            "CREATE TABLE threads(id, cwd, source, rollout_path, updated_at);
        INSERT INTO threads VALUES ('{SESSION}','{}','appServer','{}',9);",
            home.display(),
            file.display()
        ),
    );
    let rows = [
        json!({"type":"session_meta","payload":{"id":SESSION,"cwd":home}}),
        json!({"type":"turn_context","payload":{"model":"gpt-example"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":"environment"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"hello"}}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"hi"}}),
    ];
    fs::write(file, rows.map(|row| row.to_string()).join("\n")).unwrap();
    let mut data = Data::default();
    read(&home, std::slice::from_ref(&home), &mut data);
    assert!(data.errors.is_empty());
    assert_eq!(data.threads.len(), 1);
    let t = &data.threads[0];
    assert_eq!(t.updated_ms, 9000);
    assert_eq!(t.title, "hello");
    assert_eq!(t.turns.len(), 1);
    assert_eq!(t.turns[0].reply.text(), "hi");
    assert_eq!(t.turns[0].model.id.as_deref(), Some("gpt-example"));
}

#[test]
fn claude_checks_cwd_and_skips_tools_thinking_and_sidechains() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let root = home.join("example.app");
    let other = home.join("example-app");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&other).unwrap();
    let key = other
        .to_string_lossy()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let dir = home.join(".claude/projects").join(key);
    fs::create_dir_all(&dir).unwrap();
    let rows = [
        json!({"sessionId":SESSION,"type":"user","cwd":other,"message":{"content":"wrong directory"}}),
        json!({"sessionId":SESSION,"type":"user","cwd":root,"message":{"content":"start"}}),
        json!({"sessionId":SESSION,"type":"user","cwd":root,"isSidechain":true,"message":{"content":"delegation"}}),
        json!({"sessionId":SESSION,"type":"user","cwd":root,"isMeta":true,"message":{"content":"instructions"}}),
        json!({"sessionId":SESSION,"type":"user","cwd":root,"promptSource":"system","message":{"content":"system reminder"}}),
        json!({"sessionId":SESSION,"type":"user","cwd":root,"message":{"content":[{"type":"tool_result","content":"logs"}]}}),
        json!({"sessionId":SESSION,"type":"assistant","cwd":root,"timestamp":"2026-01-01T00:00:00Z","gitBranch":"main",
          "message":{"model":"claude-test","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"answer"}]}}),
        json!({"sessionId":SESSION,"type":"custom-title","customTitle":"My thread"}),
        json!({"sessionId":SESSION,"type":"ai-title","aiTitle":"Alternate"}),
    ];
    fs::write(
        dir.join(format!("{SESSION}.jsonl")),
        rows.map(|row| row.to_string()).join("\n"),
    )
    .unwrap();
    let mut data = Data::default();
    read(&home, &[root], &mut data);
    assert!(data.errors.is_empty());
    assert_eq!(data.threads.len(), 1);
    let t = &data.threads[0];
    assert_eq!(t.id, format!("claude:{SESSION}"));
    assert_eq!(t.updated_ms, 1767225600000);
    assert_eq!(t.title, "My thread");
    assert_eq!(t.turns.len(), 1);
    assert_eq!(t.turns[0].prompt, "start");
    assert_eq!(t.turns[0].reply.text(), "answer");
    assert_eq!(t.turns[0].session.as_deref(), Some(SESSION));
    assert_eq!(t.turns[0].model.id.as_deref(), Some("claude-test"));
    assert_eq!(t.turns[0].model.provider, Provider::Claude);
}

/// Saves one session of a project in the folder of this name, and reads it.
fn read_session(home: &Path, root: &Path, folder: &str, lines: &[String]) -> Data {
    let dir = home.join(".claude/projects").join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{SESSION}.jsonl")), lines.join("\n")).unwrap();
    let mut data = Data::default();
    read(home, &[root.to_owned()], &mut data);
    data
}

fn said(cwd: &Path, role: &str, text: &str) -> String {
    json!({"sessionId":SESSION,"type":role,"cwd":cwd,"message":{"content":text}}).to_string()
}

fn dashes(path: &Path) -> String {
    let path = path.to_str().unwrap();
    path.replace(|c: char| !c.is_ascii_alphanumeric(), "-")
}

#[test]
fn a_claude_chat_keeps_what_was_said_after_the_agent_changed_folder() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let root = home.join("project");
    let inside = root.join("crates/x");
    fs::create_dir_all(&inside).unwrap();
    let data = read_session(
        &home,
        &root,
        &dashes(&root),
        &[
            said(&root, "user", "first"),
            said(&inside, "assistant", "from a subfolder"),
            said(&home.join("deleted since"), "user", "second"),
            said(&home, "assistant", "from outside"),
        ],
    );
    assert!(data.errors.is_empty());
    let turns: Vec<_> = data.threads[0]
        .turns
        .iter()
        .map(|turn| (turn.prompt.as_str(), turn.reply.text()))
        .collect();
    assert_eq!(
        turns,
        [("first", "from a subfolder"), ("second", "from outside")]
    );
}

#[test]
fn claude_chats_are_found_for_folders_with_accents_emoji_and_long_names() {
    // The name on disk, the path as Claude Code writes it, and its folder.
    let long = "a".repeat(120);
    let long_folder = |home: &Path| {
        let name = dashes(&home.join(&long).join(&long));
        format!("{}-1x2y3z", &name[..200])
    };
    for (disk, composed, folder) in [
        ("Mu\u{308}ller", "M\u{fc}ller", None),
        ("👩🏽‍🍳", "👩🏽‍🍳", Some("-------")),
        (&*format!("{long}/{long}"), &*format!("{long}/{long}"), None),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let root = home.join(disk);
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        // Only a Mac takes both spellings for the same folder.
        let cwd = if cfg!(target_os = "macos") {
            home.join(composed)
        } else {
            root.clone()
        };
        let folder = match folder {
            Some(name) => format!("{}-{name}", dashes(&home)),
            None if disk.len() > 200 => long_folder(&home),
            None => dashes(&home.join(composed)),
        };
        let data = read_session(&home, &root, &folder, &[said(&cwd, "user", "hello")]);
        assert!(data.errors.is_empty());
        assert_eq!(data.threads.len(), 1, "{disk}");
    }
}

#[test]
fn damaged_lines_are_reported_and_commands_read_as_typed() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let root = home.join("project");
    fs::create_dir(&root).unwrap();
    let command = "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>the login</command-args>";
    let data = read_session(
        &home,
        &root,
        &dashes(&root),
        &[
            said(&root, "user", command),
            "{\"sessionId\":".into(),
            said(&root, "user", "<bash-input>ls -a</bash-input>"),
        ],
    );
    assert_eq!(data.errors, ["Claude Code"]);
    let thread = &data.threads[0];
    assert_eq!(thread.title, "/review the login");
    assert_eq!(thread.turns[1].prompt, "! ls -a");
}
