use super::{Data, Exchange, Imports, Thread, native_id, query, query_json_lines, timestamp};
use crate::{accounts::Provider, models::Model};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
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
    for root in roots {
        let key = root
            .to_string_lossy()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        let dir = home.join(".claude/projects").join(key);
        if claude(&dir, root, data, imports.get(root)).is_err()
            && !data.errors.contains(&"Claude Code")
        {
            data.errors.push("Claude Code");
        }
    }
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
        model: model.clone(),
        session: Some(id.into()),
    });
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
                && rollout(dir, Path::new(path), &id, model, &mut thread).is_err()
            {
                result = Err(());
                continue;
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
) -> io::Result<()> {
    let Ok(file) = file.canonicalize() else {
        return Ok(());
    };
    let dir = dir.canonicalize()?;
    if !file.is_file()
        || file
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        || (!file.starts_with(dir.join("sessions"))
            && !file.starts_with(dir.join("archived_sessions")))
    {
        return Ok(());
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

fn jsonl(file: &Path, mut accept: impl FnMut(Value)) -> io::Result<()> {
    let mut reader = BufReader::new(File::open(file)?);
    let mut line = Vec::new();
    const LIMIT: u64 = 16 * 1024 * 1024;
    loop {
        line.clear();
        let size = reader.by_ref().take(LIMIT).read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(());
        }
        if size as u64 == LIMIT && !line.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
        } else if let Ok(value) = serde_json::from_slice(&line) {
            accept(value);
        }
    }
}

fn claude(dir: &Path, root: &Path, data: &mut Data, imports: Option<&Imports>) -> io::Result<()> {
    if !dir.try_exists()? {
        return Ok(());
    }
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
        let mut cwd = None;
        let mut model = Model::default();
        jsonl(&path, |row| {
            if row["isSidechain"] == true || row["sessionId"] != id {
                return;
            }
            match row["type"].as_str() {
                Some("custom-title") => custom = string(&row["customTitle"]),
                Some("ai-title") => ai = string(&row["aiTitle"]),
                Some(role @ ("user" | "assistant")) => {
                    let Some(path) = row["cwd"].as_str() else {
                        return;
                    };
                    if cwd.as_deref() != Some(path) {
                        let incoming = Path::new(path);
                        if !incoming.is_absolute()
                            || incoming.canonicalize().as_deref().ok() != Some(root)
                        {
                            return;
                        }
                        cwd = Some(path.to_owned());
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
        })?;
        if !thread.turns.is_empty() {
            thread.title = custom.or(ai).unwrap_or(thread.title);
            data.threads.push(thread);
        }
    }
    Ok(())
}
