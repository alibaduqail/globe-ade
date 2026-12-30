use super::{Data, Exchange, Imports, Thread, native_id, query, query_json_lines, timestamp};
use crate::{accounts::Provider, models::Model};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

pub(super) fn read(home: &Path, roots: &[PathBuf], data: &mut Data) {
    if roots.is_empty() {
        return;
    }
    let imports = Imports::by_project(&data.threads);
    if codex(&home.join(".codex"), roots, data, &imports).is_err() {
        data.errors.push("Codex");
    }
    if data.profiles_only {
        return;
    }
    let sessions = home.join(".claude/projects");
    for root in roots {
        let read = claude_folders(&sessions, root).and_then(|dirs| {
            // A folder that can't be read doesn't take the next one with it.
            let mut result = Ok(());
            for dir in dirs {
                result = result.and(claude(&dir, root, data, imports.get(root)));
            }
            result
        });
        if read.is_err() && !data.errors.contains(&"Claude Code") {
            data.errors.push("Claude Code");
        }
    }
}

/// Where Claude Code keeps the sessions of a project. It names the folder after
/// the path, with a dash for each UTF-16 unit that isn't an ASCII letter or digit.
/// It composes accents first, which the path on a Mac's disk may not, and cuts a
/// long name short. Then only the sessions can say which folder it is.
fn claude_folders(sessions: &Path, root: &Path) -> io::Result<Vec<PathBuf>> {
    let path = root.to_string_lossy();
    let key = |text: &str| -> String {
        let units = text.encode_utf16().map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        });
        units.collect()
    };
    let usual = sessions.join(key(&path));
    if usual.try_exists().or_else(|error| match error.kind() {
        io::ErrorKind::InvalidFilename => Ok(false),
        _ => Err(error),
    })? {
        return Ok(vec![usual]);
    }
    if !sessions.try_exists()? {
        return Ok(vec![]);
    }
    // An accent can belong to the letter before it.
    let plain = path.find(|c: char| !c.is_ascii()).unwrap_or(path.len());
    let start = key(&path[..plain.saturating_sub(1).min(180)]);
    let mut found = Vec::new();
    for dir in fs::read_dir(sessions)? {
        let dir = dir?;
        if dir.file_name().to_string_lossy().starts_with(&start) && began_in(&dir.path(), root) {
            found.push(dir.path());
        }
    }
    Ok(found)
}

/// Whether the first session that says where it ran was started in `root`.
fn began_in(dir: &Path, root: &Path) -> bool {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let sessions = files.filter(|file| file.path().extension().is_some_and(|ext| ext == "jsonl"));
    for session in sessions {
        let Ok(file) = File::open(session.path()) else {
            continue;
        };
        // What comes before the first message is short.
        let lines = BufReader::new(file.take(1024 * 1024)).lines();
        let mut rows = lines
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<Value>(&line).ok());
        if let Some(cwd) = rows.find_map(|row| string(&row["cwd"])) {
            return same_folder(Path::new(&cwd), root);
        }
    }
    false
}

/// Compares the folders and not their names, which can spell an accent in two ways.
fn same_folder(a: &Path, b: &Path) -> bool {
    let id = |path: &Path| path.metadata().ok().map(|meta| (meta.dev(), meta.ino()));
    a.is_absolute() && id(a).is_some_and(|a| Some(a) == id(b))
}

fn selected(path: &Value, roots: &[PathBuf]) -> Option<PathBuf> {
    let path = Path::new(path.as_str()?);
    if !path.is_absolute() {
        return None;
    }
    let root = path.canonicalize().ok()?;
    roots.contains(&root).then_some(root)
}

fn needed(project: Option<&Imports>, provider: Provider, id: &str) -> bool {
    native_id(provider, id).is_some_and(|id| project.is_none_or(|p| !p.contains(id, false)))
}

fn string(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
}

fn text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn prompt(thread: &mut Thread, id: &str, model: &Model, mut text: String) {
    for tag in [
        "in-app-browser-context",
        "system-reminder",
        "environment_context",
        "user_instructions",
    ] {
        if text.trim_start().starts_with(&format!("<{tag}>"))
            && let Some((_, rest)) = text.split_once(&format!("</{tag}>"))
        {
            text = rest.trim_start().to_owned();
        }
    }
    text = typed(text);
    if text.trim().is_empty()
        || [
            "<task-notification>",
            "<local-command-",
            "<command-name>",
            "[Request interrupted",
            "This session is being continued",
            "<send_user_message_question_reply>",
            "<subagent_notification>",
            "<turn_aborted>",
            "# AGENTS.md instructions for ",
        ]
        .iter()
        .any(|prefix| text.trim_start().starts_with(prefix))
    {
        return;
    }
    if thread.title.is_empty() {
        thread.title = text.chars().take(160).collect();
    }
    thread.turns.push(Exchange {
        prompt: text,
        reply: String::new(),
        outcome: super::Outcome::Completed,
        external_author: None,
        model: model.clone(),
        session: Some(id.into()),
    });
}

/// Claude Code saves a slash command and a shell line in tags. This is what the
/// user typed.
fn typed(text: String) -> String {
    let tag = |name: &str| -> Option<&str> {
        let (_, rest) = text.split_once(&format!("<{name}>"))?;
        Some(rest.split_once(&format!("</{name}>"))?.0.trim())
    };
    let start = text.trim_start();
    if start.starts_with("<command-message>")
        && let Some(name) = tag("command-name")
    {
        let args = tag("command-args").unwrap_or_default();
        format!("{name} {args}").trim_end().to_owned()
    } else if start.starts_with("<bash-input>")
        && let Some(line) = tag("bash-input")
    {
        format!("! {line}")
    } else {
        text
    }
}

fn reply(thread: &mut Thread, text: &str) {
    if let Some(last) = thread.turns.last_mut()
        && !text.trim().is_empty()
    {
        if !last.reply.is_empty() {
            last.reply.push_str("\n\n");
        }
        last.reply.push_str(text);
    }
}

fn codex(
    dir: &Path,
    roots: &[PathBuf],
    data: &mut Data,
    imports: &HashMap<PathBuf, Imports>,
) -> Result<(), ()> {
    let state = dir.join("state_5.sqlite");
    if !state.try_exists().map_err(|_| ())? {
        return Ok(());
    }
    let tables = query(&state, "SELECT name FROM sqlite_schema WHERE type='table'")?;
    let has = |name: &str| tables.iter().any(|row| row["name"] == name);
    if has("projects") && has("project_roots") {
        for row in query(
            &state,
            "SELECT path, name FROM project_roots JOIN projects ON projects.id = project_id",
        )? {
            if let Some(root) = selected(&row["path"], roots)
                && let Some(name) = string(&row["name"])
            {
                let profile = data.profiles.entry(root).or_default();
                if profile.name.is_empty() {
                    profile.name = name;
                }
            }
        }
    }
    if data.profiles_only || !has("threads") {
        return Ok(());
    }
    let history = dir.join("thread_history_1.sqlite");
    let paginated = history.try_exists().map_err(|_| ())?;
    let sessions: Vec<_> = query(&state, "SELECT id, cwd FROM threads")?
        .into_iter()
        .filter_map(|row| {
            let root = selected(&row["cwd"], roots)?;
            let id = string(&row["id"])?;
            needed(imports.get(&root), Provider::Codex, &id).then_some(id)
        })
        .collect();
    let mut result = Ok(());
    for batch in sessions.chunks(32) {
        let mut threads = HashMap::new();
        let ids = sql_ids(batch.iter());
        for row in query(
            &state,
            &format!("SELECT * FROM threads WHERE id IN ({ids})"),
        )? {
            if !row["attached_thread_parent_id"].is_null()
                || !row["agent_path"].is_null()
                || !matches!(
                    row["source"].as_str(),
                    None | Some(
                        "cli"
                            | "vscode"
                            | "appServer"
                            | "app-server"
                            | r#"{"custom":"atlas"}"#
                            | r#"{"custom":"chatgpt"}"#
                    )
                )
            {
                continue;
            }
            let id = string(&row["id"]).ok_or(())?;
            let Some(root) = selected(&row["cwd"], roots) else {
                continue;
            };
            let model = Model {
                provider: Provider::Codex,
                id: string(&row["model"]),
                backend: string(&row["model_provider"]).filter(|s| s != "openai"),
            };
            let thread = Thread {
                id: format!("codex:{id}"),
                root,
                cwd: None,
                title: string(&row["name"])
                    .or_else(|| string(&row["title"]))
                    .unwrap_or_default(),
                updated_ms: row["updated_at_ms"].as_i64().unwrap_or_else(|| {
                    row["updated_at"]
                        .as_i64()
                        .unwrap_or_default()
                        .saturating_mul(1000)
                }),
                pinned: row["is_pinned"] == 1,
                archived: row["archived"] == 1,
                branch: string(&row["git_branch"]),
                turns: vec![],
                native_ids: vec![(Provider::Codex, id.clone())],
            };
            threads.insert(id, (thread, model, row));
        }
        if paginated && !threads.is_empty() {
            let ids = sql_ids(threads.keys());
            let sql = format!(
                "SELECT json_object('thread_id', thread_id, 'item_json', item_json) FROM thread_items
                WHERE thread_id IN ({ids}) AND item_type IN ('userMessage','agentMessage')
                ORDER BY thread_id, rollout_ordinal"
            );
            for row in query_json_lines(&history, &sql)? {
                let id = row["thread_id"].as_str().ok_or(())?;
                let Some((thread, model, _)) = threads.get_mut(id) else {
                    continue;
                };
                let Ok(item) =
                    serde_json::from_str::<Value>(row["item_json"].as_str().unwrap_or(""))
                else {
                    threads.remove(id);
                    result = Err(());
                    continue;
                };
                match item["type"].as_str() {
                    Some("userMessage") => prompt(thread, id, model, text(&item["content"])),
                    Some("agentMessage") => {
                        reply(thread, item["text"].as_str().unwrap_or_default())
                    }
                    _ => {}
                }
            }
        }
        for (id, (mut thread, model, row)) in threads {
            if thread.turns.is_empty()
                && row["history_mode"] != "paginated"
                && let Some(path) = row["rollout_path"].as_str()
            {
                match rollout(dir, Path::new(path), &id, model, &mut thread) {
                    Ok(false) => {}
                    Ok(true) => result = Err(()),
                    Err(_) => {
                        result = Err(());
                        continue;
                    }
                }
            }
            if !thread.turns.is_empty() {
                data.threads.push(thread);
            }
        }
    }
    result
}

fn sql_ids<'a>(ids: impl Iterator<Item = &'a String>) -> String {
    ids.map(|id| format!("'{}'", id.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",")
}

fn rollout(
    dir: &Path,
    file: &Path,
    id: &str,
    mut model: Model,
    thread: &mut Thread,
) -> io::Result<bool> {
    let Ok(file) = file.canonicalize() else {
        return Ok(false);
    };
    let dir = dir.canonicalize()?;
    if !file.is_file()
        || file
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        || (!file.starts_with(dir.join("sessions"))
            && !file.starts_with(dir.join("archived_sessions")))
    {
        return Ok(false);
    }
    let mut matched = false;
    jsonl(&file, |row| {
        let payload = &row["payload"];
        match row["type"].as_str() {
            Some("session_meta") => {
                matched = payload["id"] == id
                    && selected(&payload["cwd"], std::slice::from_ref(&thread.root)).is_some();
            }
            Some("turn_context") => model.id = string(&payload["model"]),
            Some("event_msg") if matched => {
                if let Some(message) = string(&payload["message"]) {
                    match payload["type"].as_str() {
                        Some("user_message") => prompt(thread, id, &model, message),
                        Some("agent_message") => reply(thread, &message),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    })
}

/// Passes on each row, and returns whether it had to leave out a damaged one.
fn jsonl(file: &Path, mut accept: impl FnMut(Value)) -> io::Result<bool> {
    let mut damaged = false;
    let mut reader = BufReader::new(File::open(file)?);
    let mut line = Vec::new();
    const LIMIT: u64 = 16 * 1024 * 1024;
    loop {
        line.clear();
        let size = reader.by_ref().take(LIMIT).read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(damaged);
        }
        let whole = line.ends_with(b"\n");
        if size as u64 == LIMIT && !whole {
            reader.skip_until(b'\n')?;
            damaged = true;
        } else if let Ok(value) = serde_json::from_slice(&line) {
            accept(value);
        } else {
            // The CLI may still be writing the last line.
            damaged |= whole && !line.trim_ascii().is_empty();
        }
    }
}

fn claude(dir: &Path, root: &Path, data: &mut Data, imports: Option<&Imports>) -> io::Result<()> {
    let mut result = Ok(());
    for file in fs::read_dir(dir)? {
        let file = file?;
        let path = file.path();
        if !file.file_type()?.is_file() || path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|id| needed(imports, Provider::Claude, id))
        else {
            continue;
        };
        let mut thread = Thread {
            id: format!("claude:{id}"),
            root: root.to_owned(),
            title: String::new(),
            updated_ms: 0,
            pinned: false,
            archived: false,
            branch: None,
            cwd: None,
            turns: vec![],
            native_ids: vec![(Provider::Claude, id.to_owned())],
        };
        let mut custom = None;
        let mut ai = None;
        let mut here = false;
        let mut model = Model::default();
        let read = jsonl(&path, |row| {
            if row["isSidechain"] == true || row["sessionId"] != id {
                return;
            }
            match row["type"].as_str() {
                Some("custom-title") => custom = string(&row["customTitle"]),
                Some("ai-title") => ai = string(&row["aiTitle"]),
                Some(role @ ("user" | "assistant")) => {
                    // Two projects can share this folder, so the session has to
                    // start in this one. Its shell may go anywhere after that.
                    if !here {
                        let cwd = Path::new(row["cwd"].as_str().unwrap_or_default());
                        here = cwd.ancestors().any(|dir| same_folder(dir, root));
                        if !here {
                            return;
                        }
                    }
                    thread.updated_ms = thread
                        .updated_ms
                        .max(timestamp(row["timestamp"].as_str().unwrap_or_default()));
                    if let Some(branch) = string(&row["gitBranch"]) {
                        thread.branch = Some(branch);
                    }
                    let message = &row["message"];
                    let body = text(&message["content"]);
                    if role == "assistant" {
                        if let Some(name) = string(&message["model"]).filter(|s| s != "<synthetic>")
                        {
                            model.id = Some(name);
                            if let Some(last) = thread.turns.last_mut() {
                                last.model = model.clone();
                            }
                        }
                        reply(&mut thread, &body);
                    } else if row["isMeta"] != true
                        && row["isCompactSummary"] != true
                        && row["toolUseResult"].is_null()
                        && row["promptSource"] != "system"
                        && matches!(row["turnOrigin"].as_str(), None | Some("human" | "sdk"))
                    {
                        prompt(&mut thread, id, &model, body);
                    }
                }
                _ => {}
            }
        });
        match read {
            Ok(false) => {}
            Ok(true) => result = Err(io::ErrorKind::InvalidData.into()),
            Err(error) => {
                result = Err(error);
                continue;
            }
        }
        if !thread.turns.is_empty() {
            thread.title = custom.or(ai).unwrap_or(thread.title);
            data.threads.push(thread);
        }
    }
    result
}
