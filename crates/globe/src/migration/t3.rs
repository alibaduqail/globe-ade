use super::{Data, Exchange, Thread, query, query_json_lines, timestamp};
use crate::{accounts::Provider, models::Model, spaces::Profile};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub(super) fn read(home: &Path, roots: &[PathBuf], data: &mut Data) {
    let file = home.join(".t3/userdata/statev2.sqlite");
    if !matches!(file.try_exists(), Ok(false)) && load(&file, roots, data).is_err() {
        data.errors.push("T3 Code");
    }
}

fn load(file: &Path, roots: &[PathBuf], data: &mut Data) -> Result<(), ()> {
    let projects = query(
        file,
        "SELECT project_id, workspace_root,
        CASE WHEN has_custom_title THEN title END AS name,
        default_model_selection_json AS settings
        FROM projection_projects WHERE deleted_at IS NULL AND archived_at IS NULL",
    )?;
    let mut result = Ok(());
    for project in projects {
        let Some(path) = project["workspace_root"].as_str().map(Path::new) else {
            continue;
        };
        let Ok(root) = path.canonicalize() else {
            continue;
        };
        if !path.is_absolute() || !roots.contains(&root) {
            continue;
        }
        let mut profile = Profile::default();
        if let Some(name) = project["name"].as_str() {
            profile.name = name.to_owned();
        }
        match project_model(&project["settings"]) {
            Ok(model) => profile.model = model,
            Err(()) => result = Err(()),
        }
        if profile != Profile::default() {
            data.profiles.insert(root.clone(), profile);
        }
        if data.profiles_only {
            continue;
        }
        let Some(id) = project["project_id"].as_str() else {
            result = Err(());
            continue;
        };
        let id = id.replace('\'', "''");
        let Ok(rows) = query_json_lines(file, &format!("{THREADS} AND t.project_id = '{id}'"))
        else {
            result = Err(());
            continue;
        };
        for row in rows {
            match thread(row, &root) {
                Ok(chat) => data.threads.push(chat),
                Err(()) => result = Err(()),
            }
        }
    }
    result
}

fn project_model(raw: &Value) -> Result<Model, ()> {
    if raw.is_null() {
        return Ok(Model::default());
    }
    let settings: Value = serde_json::from_str(raw.as_str().ok_or(())?).map_err(|_| ())?;
    Ok(settings["instanceId"]
        .as_str()
        .and_then(provider)
        .map(|driver| model(driver, settings["model"].as_str()))
        .unwrap_or_default())
}

// One snapshot per project keeps the active native reference and the last
// message consistent, even if T3 switches providers during the import.
// Preserve invalid payloads as JSON null so decoding rejects the whole chat
// without dropping a message or aborting SQLite's scan of its neighbors.
const THREADS: &str = "
SELECT CASE WHEN json_valid(t.payload_json) THEN json_object(
       'thread_id', t.thread_id, 'title', t.title, 'updated_at', t.updated_at,
       'archived_at', t.archived_at, 'active_provider_thread_id', t.active_provider_thread_id,
       'default_provider', t.default_provider, 'model', json_extract(t.payload_json, '$.modelSelection.model'),
       'history_origin', json_extract(t.payload_json, '$.historyOrigin'),
       'branch', json_extract(t.payload_json, '$.branch'),
       'cwd', json_extract(t.payload_json, '$.worktreePath'),
       'pinned', json_extract(t.payload_json, '$.pinnedAt'),
       'providers', (SELECT json_group_array(CASE WHEN json_valid(p.payload_json) THEN json_object(
          'id', p.provider_thread_id, 'provider', p.provider,
          'native', json_extract(p.payload_json, '$.nativeThreadRef.nativeId'),
          'resumable', p.status = 'idle'
            AND json_extract(p.payload_json, '$.nativeThreadRef.strength') IS 'strong'
            AND json_extract(p.payload_json, '$.nativeThreadRef.driver') IS p.provider
        ) END) FROM orchestration_v2_projection_provider_threads p
        WHERE p.thread_id = t.thread_id),
       'messages', (SELECT json_group_array(CASE WHEN json_valid(m.payload_json)
          AND (r.run_id IS NULL OR json_valid(r.payload_json)) THEN json_object(
          'role', m.role, 'text', json_extract(m.payload_json, '$.text'),
          'run', m.run_id, 'provider', r.provider, 'provider_thread', r.provider_thread_id,
          'model', json_extract(r.payload_json, '$.modelSelection.model'),
          'status', r.status
        ) END ORDER BY m.created_at, m.message_id)
        FROM orchestration_v2_projection_messages m
        LEFT JOIN orchestration_v2_projection_runs r
          ON m.run_id = r.run_id AND t.thread_id = r.thread_id
        WHERE m.thread_id = t.thread_id AND r.status IS NOT 'rolled_back'
          AND (m.role = 'assistant' OR (m.role = 'user'
            AND CASE WHEN json_valid(m.payload_json) THEN
                json_extract(m.payload_json, '$.createdBy') = 'user'
            AND json_extract(m.payload_json, '$.senderThreadId') IS NULL
            AND json_extract(m.payload_json, '$.delegatedCompletion') IS NULL
            AND json_extract(m.payload_json, '$.notification') IS NULL
            AND json_extract(m.payload_json, '$.idleCompaction') IS NULL
            ELSE 1 END))
       )) ELSE 'null' END
FROM orchestration_v2_projection_threads t
WHERE t.deleted_at IS NULL
  AND CASE WHEN json_valid(t.payload_json) THEN
        json_extract(t.payload_json, '$.lineage.relationshipToParent') IS NOT 'subagent'
    AND json_extract(t.payload_json, '$.lineage.workflowStep') IS NOT 1
    AND json_extract(t.payload_json, '$.delegatedFrom') IS NULL
  ELSE 1 END";

#[derive(Deserialize)]
struct Reference {
    id: String,
    provider: String,
    native: Option<String>,
    resumable: Option<i32>,
}

#[derive(Deserialize)]
struct Message {
    role: String,
    text: String,
    run: Option<String>,
    provider: Option<String>,
    provider_thread: Option<String>,
    model: Option<String>,
    status: Option<String>,
}

fn thread(mut row: Value, root: &Path) -> Result<Thread, ()> {
    let refs: Vec<Reference> = serde_json::from_value(row["providers"].take()).map_err(|_| ())?;
    let messages: Vec<Message> = serde_json::from_value(row["messages"].take()).map_err(|_| ())?;
    let mut thread = Thread {
        id: format!("t3:{}", row["thread_id"].as_str().ok_or(())?),
        root: root.to_owned(),
        title: row["title"].as_str().unwrap_or_default().into(),
        updated_ms: timestamp(row["updated_at"].as_str().unwrap_or_default()),
        pinned: !row["pinned"].is_null(),
        archived: !row["archived_at"].is_null(),
        branch: row["branch"].as_str().map(str::to_owned),
        cwd: row["cwd"].as_str().map(PathBuf::from),
        turns: Vec::new(),
        native_ids: Vec::new(),
    };
    let mut active = None;
    for reference in refs {
        let (Some(provider), Some(id)) = (provider(&reference.provider), reference.native) else {
            continue;
        };
        if reference.resumable == Some(1) && row["active_provider_thread_id"] == reference.id {
            active = Some((provider, id.clone()));
        }
        thread.native_ids.push((provider, id));
    }

    // A steer starts another visible exchange in the same run. Match each
    // response to its own run, including when a queued prompt intervenes.
    let mut latest = HashMap::<Option<String>, usize>::new();
    for message in messages {
        if message.text.trim().is_empty() {
            continue;
        }
        if message.role == "assistant" {
            if let Some(&index) = latest.get(&message.run) {
                let reply = &mut thread.turns[index].reply;
                if !reply.is_empty() {
                    reply.push_str("\n\n");
                }
                reply.push_str(&message.text);
            }
            continue;
        }
        // T3's v1 imports have no run rows. Their only provider is on the thread.
        let (driver, selection, resumable) = if message.run.is_none() {
            (
                row["default_provider"].as_str(),
                row["model"].as_str(),
                row["history_origin"] == "v1_import" && thread.native_ids.len() == 1,
            )
        } else {
            (
                message.provider.as_deref(),
                message.model.as_deref(),
                message.status.as_deref() == Some("completed")
                    && message.provider_thread.as_deref()
                        == row["active_provider_thread_id"].as_str(),
            )
        };
        let Some(driver) = driver.and_then(provider) else {
            continue;
        };
        let session = active
            .as_ref()
            .filter(|(p, _)| resumable && *p == driver)
            .map(|(_, id)| id.clone());
        latest.insert(message.run, thread.turns.len());
        thread.turns.push(Exchange {
            prompt: message.text,
            reply: String::new(),
            model: model(driver, selection),
            session,
        });
    }
    Ok(thread)
}

fn provider(id: &str) -> Option<Provider> {
    match id {
        "claudeAgent" => Some(Provider::Claude),
        "codex" => Some(Provider::Codex),
        _ => None,
    }
}

fn model(provider: Provider, id: Option<&str>) -> Model {
    let mut model = Model {
        provider,
        id: id.map(str::to_owned),
        backend: None,
    };
    if model.validate().is_err() {
        model.id = None;
    }
    model
}

#[cfg(test)]
mod tests {
    use super::{Data, Provider, read};
    use std::{fs, process::Command};

    fn fixture(extra: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let home = tempfile::tempdir().expect("home");
        let folder = home.path().join(".t3/userdata");
        fs::create_dir_all(&folder).expect("T3 folder");
        let root = home.path().canonicalize().expect("root");
        let sql = r#"
            CREATE TABLE projection_projects(project_id, workspace_root, has_custom_title, title,
                default_model_selection_json, deleted_at, archived_at);
            INSERT INTO projection_projects VALUES
                ('p''1', '$ROOT', 1, 'Demo', '{"instanceId":"codex","model":"gpt"}', NULL, NULL),
                ('other', '/', 1, 'Other', NULL, NULL, NULL);
            CREATE TABLE orchestration_v2_projection_threads(thread_id, project_id, title,
                updated_at, archived_at, deleted_at, active_provider_thread_id, default_provider, payload_json);
            INSERT INTO orchestration_v2_projection_threads VALUES
                ('mix','p''1','Chat','2025-01-01T00:00:00Z',1,NULL,'b','codex',
                    '{"branch":"feature","worktreePath":"/tree","pinnedAt":"date"}'),
                ('old','p''1','Old','',NULL,NULL,'c','claudeAgent','{"historyOrigin":"v1_import","modelSelection":{"model":"sonnet"}}'),
                ('live','p''1','Live','',NULL,NULL,'d','codex','{"historyOrigin":"v1_import"}'),
                ('child','p''1','','',NULL,NULL,NULL,'codex','{"lineage":{"relationshipToParent":"subagent"}}'),
                ('removed','p''1','','',NULL,1,NULL,'codex','{}'),
                ('unselected','other','','',NULL,NULL,NULL,'codex','{}');
            CREATE TABLE orchestration_v2_projection_provider_threads(thread_id, provider_thread_id,
                provider, status, payload_json);
            INSERT INTO orchestration_v2_projection_provider_threads VALUES
                ('mix','a','claudeAgent','idle','{"nativeThreadRef":{"driver":"claudeAgent","nativeId":"old","strength":"strong"}}'),
                ('mix','b','codex','idle','{"nativeThreadRef":{"driver":"codex","nativeId":"new","strength":"strong"}}'),
                ('old','c','claudeAgent','idle','{"nativeThreadRef":{"driver":"claudeAgent","nativeId":"legacy","strength":"strong"}}'),
                ('live','d','codex','active','{"nativeThreadRef":{"driver":"codex","nativeId":"busy","strength":"strong"}}');
            CREATE TABLE orchestration_v2_projection_runs(thread_id, run_id, provider_thread_id, provider, status, payload_json);
            INSERT INTO orchestration_v2_projection_runs VALUES
                ('mix','r1','a','claudeAgent','completed','{"modelSelection":{"model":"opus"}}'),
                ('mix','r2','b','codex','completed','{"modelSelection":{"model":"gpt"}}');
            CREATE TABLE orchestration_v2_projection_messages(thread_id, message_id, run_id, created_at, role, payload_json);
            INSERT INTO orchestration_v2_projection_messages VALUES
                ('mix','2','r2',2,'user','{"createdBy":"user","text":"queued"}'),
                ('mix','1','r1',1,'user','{"createdBy":"user","text":"first"}'),
                ('mix','3','r1',3,'assistant','{"text":"progress"}'),
                ('mix','4','r1',4,'assistant','{"text":"done"}'),
                ('mix','5','r2',5,'user','{"createdBy":"agent","text":"internal"}'),
                ('mix','6','r2',6,'assistant','{"text":"answer"}'),
                ('old','7',NULL,1,'user','{"createdBy":"user","text":"legacy prompt"}'),
                ('live','8',NULL,1,'user','{"createdBy":"user","text":"still running"}');
        "#.replace("$ROOT", &root.to_string_lossy().replace('\'', "''"));
        assert!(
            Command::new("/usr/bin/sqlite3")
                .args(["-init", "/dev/null"])
                .arg(folder.join("statev2.sqlite"))
                .arg(format!("{sql} {extra}"))
                .status()
                .expect("sqlite3")
                .success()
        );
        (home, root)
    }

    #[test]
    fn unrelated_bad_project_settings_cannot_hide_selected_chats() {
        let (home, root) = fixture(
            "UPDATE projection_projects SET default_model_selection_json='broken' WHERE project_id='other'",
        );
        let mut data = Data::default();
        read(home.path(), &[root], &mut data);
        assert_eq!(data.threads.len(), 3);
        assert!(data.errors.is_empty());
    }

    #[test]
    fn selected_bad_settings_keep_the_name_and_report_the_source_once() {
        let (home, root) = fixture(
            "UPDATE projection_projects SET default_model_selection_json='broken';
             UPDATE orchestration_v2_projection_threads SET payload_json='broken' WHERE thread_id='mix';",
        );
        for profiles_only in [true, false] {
            let mut data = Data {
                profiles_only,
                ..Data::default()
            };
            read(home.path(), std::slice::from_ref(&root), &mut data);
            assert_eq!(data.profiles[&root].name, "Demo");
            assert_eq!(data.errors, ["T3 Code"]);
            assert_eq!(data.threads.len(), if profiles_only { 0 } else { 2 });
        }
    }

    #[test]
    fn one_damaged_chat_cannot_hide_healthy_neighbors() {
        for update in [
            "messages SET payload_json='broken' WHERE message_id='3'",
            r#"messages SET payload_json='{"text":42}' WHERE message_id='3'"#,
            "messages SET payload_json='broken' WHERE message_id='2'",
            "runs SET payload_json='broken' WHERE run_id='r2'",
            "provider_threads SET payload_json='broken' WHERE provider_thread_id='a'",
            "threads SET payload_json='broken' WHERE thread_id='mix'",
        ] {
            let (home, root) = fixture(&format!("UPDATE orchestration_v2_projection_{update}"));
            let mut data = Data::default();
            read(home.path(), &[root], &mut data);
            assert_eq!(data.errors, ["T3 Code"], "{update}");
            let mut ids: Vec<_> = data.threads.iter().map(|t| t.id.as_str()).collect();
            ids.sort();
            assert_eq!(ids, ["t3:live", "t3:old"], "{update}");
        }
    }

    #[test]
    fn imports_selected_chats_and_resumes_only_the_idle_native_thread() {
        let (home, root) = fixture("");
        let mut data = Data::default();
        read(home.path(), std::slice::from_ref(&root), &mut data);
        assert!(data.errors.is_empty());
        assert_eq!(data.profiles.len(), 1);
        assert_eq!(data.profiles[&root].name, "Demo");
        assert_eq!(data.profiles[&root].model.provider, Provider::Codex);
        assert_eq!(data.threads.len(), 3);
        let chat = |id: &str| data.threads.iter().find(|t| t.id == id).expect("chat");
        let mix = chat("t3:mix");
        assert_eq!(mix.title, "Chat");
        assert_eq!(mix.updated_ms, 1_735_689_600_000);
        assert!(mix.pinned && mix.archived);
        assert_eq!(mix.branch.as_deref(), Some("feature"));
        assert_eq!(mix.cwd.as_deref(), Some(std::path::Path::new("/tree")));
        assert_eq!(mix.native_ids.len(), 2);
        assert_eq!(mix.turns.len(), 2);
        let first = &mix.turns[0];
        assert_eq!(first.prompt, "first");
        assert_eq!(first.reply, "progress\n\ndone");
        assert_eq!(first.model.provider, Provider::Claude);
        assert_eq!(first.model.id.as_deref(), Some("opus"));
        assert!(first.session.is_none());
        let last = &mix.turns[1];
        assert_eq!(last.prompt, "queued");
        assert_eq!(last.reply, "answer");
        assert_eq!(last.model.provider, Provider::Codex);
        assert_eq!(last.session.as_deref(), Some("new"));
        let old = &chat("t3:old").turns[0];
        assert_eq!(old.session.as_deref(), Some("legacy"));
        assert_eq!(old.model.id.as_deref(), Some("sonnet"));
        assert!(chat("t3:live").turns[0].session.is_none());
    }
}
