use super::{Data, Exchange, Reply, Thread, query, query_json_lines, timestamp};
use crate::{accounts::Provider, models::Model, spaces::Profile};
use globe_core::session::Outcome;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

mod timeline;

pub(super) fn read(home: &Path, roots: &[PathBuf], data: &mut Data) {
    let file = home.join(".t3/userdata/statev2.sqlite");
    if !matches!(file.try_exists(), Ok(false)) && load(&file, roots, data).is_err() {
        data.errors.push("T3 Code");
    }
}

pub(super) fn load(file: &Path, roots: &[PathBuf], data: &mut Data) -> Result<(), ()> {
    let projects = query(
        file,
        "SELECT project_id, workspace_root,
        CASE WHEN has_custom_title THEN title END AS name,
        default_model_selection_json AS settings,
        (SELECT CASE WHEN sum(name IN ('thread_id','run_id','ordinal','type','payload_json')) = 5
          THEN max(name = 'status') END
          FROM pragma_table_info('orchestration_v2_projection_turn_items')) AS timeline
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
        // Older projections have message anchors without tool statuses.
        let items = match project["timeline"].as_i64() {
            Some(1) => timeline::ITEMS.replace("$STATUS", "i.status"),
            Some(0) => timeline::ITEMS.replace("$STATUS", "NULL"),
            _ => "json('[]')".into(),
        };
        let sql = THREADS.replace("$ITEMS", &items);
        let Ok(rows) = query_json_lines(file, &format!("{sql} AND t.project_id = '{id}'")) else {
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
       'items', $ITEMS,
       'messages', (SELECT json_group_array(CASE WHEN json_valid(m.payload_json)
          AND (r.run_id IS NULL OR json_valid(r.payload_json)) THEN json_object(
          'id', m.message_id, 'role', m.role, 'text', json_extract(m.payload_json, '$.text'),
          'attachments', coalesce(json_array_length(m.payload_json, '$.attachments'), 0),
          'run', m.run_id, 'provider', r.provider, 'provider_thread', r.provider_thread_id,
          'model', json_extract(r.payload_json, '$.modelSelection.model'),
          'status', r.status, 'started', json_extract(r.payload_json, '$.startedAt') IS NOT NULL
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
            AND json_extract(m.payload_json, '$.workflowScript') IS NOT 1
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
    id: String,
    #[serde(skip)]
    position: Option<usize>,
    role: String,
    text: String,
    attachments: usize,
    run: Option<String>,
    provider: Option<String>,
    provider_thread: Option<String>,
    model: Option<String>,
    status: Option<String>,
    started: i32,
}

impl Message {
    fn outcome(&self) -> Outcome {
        match self.status.as_deref() {
            Some("completed") => Outcome::Completed,
            Some("failed") => Outcome::Failed { errors: vec![] },
            Some("interrupted" | "cancelled") => Outcome::Interrupted,
            None if self.run.is_none() => Outcome::Completed,
            _ => Outcome::Abandoned,
        }
    }
}

fn thread(mut row: Value, root: &Path) -> Result<Thread, ()> {
    let refs: Vec<Reference> = serde_json::from_value(row["providers"].take()).map_err(|_| ())?;
    let mut messages: Vec<Message> =
        serde_json::from_value(row["messages"].take()).map_err(|_| ())?;
    let mut timeline = timeline::Timeline::read(row["items"].take(), &mut messages);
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
    for mut message in messages {
        if message.text.trim().is_empty() {
            if message.attachments == 0 {
                continue;
            }
            message.text = match message.attachments {
                1 => "[Attachment not imported]".into(),
                n => format!("[{n} attachments not imported]"),
            };
        }
        if let Some(&index) = latest.get(&message.run) {
            let reply = &mut thread.turns[index].reply;
            timeline.append(message.run.as_deref(), message.position, reply);
            if message.role == "assistant" {
                reply.append(&message.text);
            }
        }
        if message.role == "assistant" {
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
        let mut session = None;
        let mut external_author = None;
        let model = if let Some(local) = driver.and_then(provider) {
            session = active
                .as_ref()
                .filter(|(p, _)| resumable && *p == local)
                .map(|(_, id)| id.clone());
            model(local, selection)
        } else {
            // Preserve history from every upstream driver, including local ACP
            // instances. The name is text only and cannot select a local CLI.
            let driver = driver.unwrap_or("T3 Code");
            let name =
                selection.map_or_else(|| driver.to_owned(), |model| format!("{driver} · {model}"));
            let label = globe_core::readable::visible(&name);
            external_author = Some(
                label
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(160)
                    .collect(),
            );
            Model::default()
        };
        let outcome = message.outcome();
        latest.insert(message.run, thread.turns.len());
        thread.turns.push(Exchange {
            external_author,
            prompt: message.text,
            reply: Reply::Timeline {
                items: Vec::new(),
                outcome,
            },
            model,
            session,
        });
    }
    for (run, index) in latest {
        timeline.append(run.as_deref(), None, &mut thread.turns[index].reply);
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
    use crate::{
        history::{History, Record},
        migration::from_t3,
    };
    use globe_core::session::{
        BlockState, Item, ItemContent, Outcome, Status, ToolCall, ToolInput, TurnState,
    };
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
    fn attachment_only_messages_and_run_outcomes_survive_an_incomplete_timeline() {
        let chat = imported_chat(
            r#"
            CREATE TABLE orchestration_v2_projection_turn_items(thread_id,run_id,ordinal,type,status);
            UPDATE orchestration_v2_projection_messages SET payload_json=
              '{"createdBy":"user","text":"","attachments":[{"path":"HIDDEN"}]}' WHERE message_id='1';
            UPDATE orchestration_v2_projection_messages SET payload_json=
              '{"text":"","attachments":[{},{}]}' WHERE message_id='6';
            UPDATE orchestration_v2_projection_runs SET status='interrupted' WHERE run_id='r1';
            UPDATE orchestration_v2_projection_runs SET status='failed' WHERE run_id='r2';
            "#,
        );
        let turns = chat.session.turns();
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[0].prompt.as_deref(),
            Some("[Attachment not imported]")
        );
        assert_eq!(turns[0].state, TurnState::Finished(Outcome::Interrupted));
        assert_eq!(
            turns[1].state,
            TurnState::Finished(Outcome::Failed { errors: vec![] })
        );
        assert_eq!(
            turns[1].items[0].content,
            ItemContent::Text("[2 attachments not imported]".into())
        );
        assert!(
            !serde_json::to_string(&chat.session)
                .unwrap()
                .contains("HIDDEN")
        );
    }

    fn imported_chat(extra: &str) -> Record {
        let (home, root) = fixture(extra);
        let storage = tempfile::tempdir().unwrap();
        let history = History::new(storage.path().into());
        let report = crate::migration::run(
            home.path(),
            storage.path().into(),
            std::slice::from_ref(&root),
            Default::default(),
            |_| {},
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        history
            .load(&root)
            .unwrap()
            .into_iter()
            .find(|chat| chat.title == "Chat")
            .unwrap()
    }

    #[test]
    fn queued_requests_count_only_after_delivery_and_replies_follow_their_run() {
        let chat = imported_chat(
            r#"
            UPDATE orchestration_v2_projection_runs SET status='cancelled',
                payload_json='{"startedAt":"2026-01-01T12:00:00Z"}' WHERE run_id='r2';
            INSERT INTO orchestration_v2_projection_runs VALUES
              ('mix','r3','b','codex','cancelled','{"startedAt":null}'),
              ('mix','r4','b','codex','queued','{}'),
              ('mix','r5','b','codex','waiting','{}');
            INSERT INTO orchestration_v2_projection_messages VALUES
              ('mix','9','r1',9,'user','{"createdBy":"user","text":"steer"}'),
              ('mix','10','r3',10,'user','{"createdBy":"user","text":"never started"}'),
              ('mix','11','r4',11,'user','{"createdBy":"user","text":"not delivered"}'),
              ('mix','12','r5',12,'user','{"createdBy":"user","text":"unfinished"}');
            CREATE TABLE orchestration_v2_projection_turn_items(thread_id,run_id,ordinal,type,status,payload_json);
            INSERT INTO orchestration_v2_projection_turn_items VALUES
              ('mix','r1',1,'user_message','completed','{"messageId":"1"}'),
              ('mix','r1',2,'assistant_message','completed','{"messageId":"3"}'),
              ('mix','r1',3,'user_message','completed','{"messageId":"9","inputIntent":"steer"}'),
              ('mix','r1',4,'assistant_message','completed','{"messageId":"4"}'),
              ('mix','r2',5,'user_message','completed','{"messageId":"2","inputIntent":"queued_turn"}'),
              ('mix','r2',6,'assistant_message','completed','{"messageId":"6"}'),
              ('mix','r3',7,'user_message','cancelled','{"messageId":"10","inputIntent":"queued_turn"}'),
              ('mix','r4',8,'user_message','pending','{"messageId":"11","inputIntent":"queued_turn"}'),
              ('mix','r5',9,'user_message','completed','{"messageId":"12"}');
            "#,
        );
        let turns = chat.session.turns();
        assert_eq!(turns.len(), 4);
        assert_eq!(
            turns[0].items[0].content,
            ItemContent::Text("progress".into())
        );
        assert_eq!(turns[1].prompt.as_deref(), Some("steer"));
        assert_eq!(turns[1].items[0].content, ItemContent::Text("done".into()));
        assert_eq!(turns[2].prompt.as_deref(), Some("queued"));
        assert_eq!(turns[2].state, TurnState::Finished(Outcome::Interrupted));
        assert_eq!(turns[3].prompt.as_deref(), Some("unfinished"));
        assert_eq!(turns[3].state, TurnState::Finished(Outcome::Abandoned));
    }

    #[test]
    fn a_foreign_provider_stays_display_only_after_saving_and_reopening() {
        let chat = imported_chat(
            r#"
            UPDATE orchestration_v2_projection_runs SET provider='acpRegistry',
                payload_json='{"modelSelection":{"model":"showcase"}}' WHERE run_id='r2';
            UPDATE orchestration_v2_projection_threads SET payload_json='{}' WHERE thread_id='mix';
            "#,
        );
        assert_eq!(chat.session.turns().len(), 2);
        assert_eq!(
            chat.session.turns()[1].items[0].content,
            ItemContent::Text("answer".into())
        );
        let last = &chat.sources[&1];
        assert_eq!(
            last.external_author.as_deref(),
            Some("acpRegistry · showcase")
        );
        assert!(chat.model.is_none());
        assert!(chat.resume(&last.model).is_none());
    }

    #[test]
    fn old_anchors_without_tool_status_match_the_run_and_role() {
        let chat = imported_chat(
            r#"
            INSERT INTO orchestration_v2_projection_runs VALUES
              ('mix','r3','b','codex','queued','{}');
            INSERT INTO orchestration_v2_projection_messages VALUES
              ('mix','9','r3',9,'user','{"createdBy":"user","text":"not delivered"}');
            CREATE TABLE orchestration_v2_projection_turn_items(thread_id,run_id,ordinal,type,payload_json);
            INSERT INTO orchestration_v2_projection_turn_items VALUES
              ('mix','r1',1,'user_message','{"messageId":"9"}'),
              ('mix','r3',2,'assistant_message','{"messageId":"9"}'),
              ('mix','r3',3,'user_message','{"messageId":"9","inputIntent":"queued_turn"}'),
              ('mix','r1',4,'command_execution','{"input":"omitted"}');
            "#,
        );
        let turns = chat.session.turns();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].items.len(), 1);
        assert_eq!(
            turns[0].items[0].content,
            ItemContent::Text("progress\n\ndone".into())
        );
        assert_eq!(turns[1].prompt.as_deref(), Some("queued"));
    }

    fn tool(item: &Item) -> &ToolCall {
        let ItemContent::ToolCall(tool) = &item.content else {
            panic!("expected a tool, got {:?}", item.content);
        };
        tool
    }

    #[test]
    fn reimport_after_project_deletion_keeps_one_writable_copy() {
        use crate::{archive::Worker, migration};
        use globe_engine::engine::space_id;

        let (home, root) = fixture(
            "UPDATE orchestration_v2_projection_threads SET deleted_at=1 WHERE thread_id <> 'old';",
        );
        let source = home.path().join(".t3/userdata/statev2.sqlite");
        let storage = tempfile::tempdir().unwrap();
        let history = History::new(storage.path().into());
        let roots = std::slice::from_ref(&root);
        let import = || from_t3(&source, storage.path(), roots);
        assert_eq!(import().imported, 1);
        let ledger = storage
            .path()
            .join(format!(".deleted-threads-{}", space_id(&root)));
        let mut deleted = Vec::new();
        for _ in 0..2 {
            let stale = history.load(&root).unwrap().remove(0);
            deleted.push(stale.id.clone());
            fs::remove_dir_all(history.list(&root).unwrap().folder).unwrap();
            fs::write(&ledger, serde_json::to_vec(&deleted).unwrap()).unwrap();

            let report = migration::run(
                home.path(),
                storage.path().into(),
                roots,
                Default::default(),
                |_| {},
            );
            assert!(report.errors.is_empty());
            assert_eq!(report.imported, 1);
            let mut copy = history.load(&root).unwrap().remove(0);
            assert!(!deleted.contains(&copy.id));
            let worker = Worker::start(storage.path().into());
            let save = |record| worker.archive.save(record, vec![]).recv_blocking().unwrap();
            assert!(save(&stale).is_err());
            copy.title = "My local edit".into();
            save(&copy).unwrap();
            drop(worker);

            let repeat = import();
            assert_eq!((repeat.imported, repeat.known), (0, 1));
            let records = history.load(&root).unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].id, copy.id);
            assert_eq!(records[0].title, "My local edit");
        }
    }

    #[test]
    fn public_work_follows_its_run_and_survives_reopening_and_reimport() {
        let (home, root) = fixture(
            r#"
            UPDATE orchestration_v2_projection_threads SET payload_json='{}' WHERE thread_id='mix';
            UPDATE orchestration_v2_projection_messages SET payload_json=
              '{"createdBy":"user","text":"","attachments":[{"path":"ATTACHMENT_PATH"}]}'
              WHERE message_id='1';
            UPDATE orchestration_v2_projection_runs SET status='interrupted' WHERE run_id='r1';
            UPDATE orchestration_v2_projection_runs SET status='failed' WHERE run_id='r2';
            INSERT INTO orchestration_v2_projection_runs VALUES
              ('mix','r3','b','codex','rolled_back','{}'),
              ('mix','r4','b','codex','cancelled','{"startedAt":null}');
            INSERT INTO orchestration_v2_projection_messages VALUES
              ('mix','9','r3',9,'user','{"createdBy":"user","text":"ROLLED_BACK"}'),
              ('mix','10','r4',10,'user','{"createdBy":"user","text":"undelivered"}');
            CREATE TABLE orchestration_v2_projection_turn_items(thread_id,run_id,ordinal,type,status,payload_json);
            INSERT INTO orchestration_v2_projection_turn_items VALUES
              ('mix','r2',7,'assistant_message','completed','{"messageId":"6"}'),
              ('mix','r1',1,'user_message','completed','{"messageId":"1"}'),
              ('mix','r2',2,'user_message','completed','{"messageId":"2","inputIntent":"queued_turn"}'),
              ('mix','r1',6,'file_change','completed','{"fileName":"main.rs","additions":4,"deletions":2,"diffStr":"SECRET_DIFF"}'),
              ('mix','r1',5,'assistant_message','completed','{"messageId":"3"}'),
              ('mix','r1',3,'command_execution','completed','{"input":"cargo test","exitCode":0,"output":"HIDDEN_RESULT"}'),
              ('mix','r2',4,'dynamic_tool','failed','{"toolName":"look_up","input":{"arg":"DYNAMIC_INPUT"},"output":"DYNAMIC_OUTPUT"}'),
              ('mix','r1',8,'assistant_message','completed','{"messageId":"4"}'),
              ('mix','r1',9,'command_execution','interrupted','{"input":"TOKEN=HIDDEN_VALUE run"}'),
              ('mix','r2',10,'command_execution','completed','{"input":"git diff","exitCode":1}'),
              ('mix','r1',11,'reasoning','completed','{"text":"PRIVATE_REASONING"}'),
              ('mix','r1',12,'approval_request','waiting','{"prompt":"APPROVAL"}'),
              ('mix','r1',13,'file_change','completed','broken'),
              ('mix','r1',14,'file_change','completed','{"threadId":"unselected","fileName":"FOREIGN_WORK"}'),
              ('unselected','r1',15,'file_change','completed','{"fileName":"FOREIGN_WORK"}'),
              ('mix','r3',16,'command_execution','completed','{"input":"ROLLED_BACK"}'),
              ('mix','r4',17,'user_message','cancelled','{"messageId":"10","inputIntent":"queued_turn"}');
            "#,
        );
        let source = home.path().join(".t3/userdata/statev2.sqlite");
        let before = fs::read(&source).unwrap();
        let storage = tempfile::tempdir().unwrap();
        let history = History::new(storage.path().into());
        let import = || from_t3(&source, storage.path(), std::slice::from_ref(&root));
        let first = import();
        assert!(first.errors.is_empty());
        assert_eq!(first.imported, 3);
        let second = import();
        assert_eq!((second.imported, second.known), (0, 3));
        assert_eq!(fs::read(&source).unwrap(), before);
        let records = history.load(&root).unwrap();
        let chat = records.iter().find(|r| r.title == "Chat").unwrap();
        assert_eq!(chat.session.status(), Status::Exited);
        assert!(chat.session.requests().is_empty());
        assert!(chat.session.background().is_empty());
        assert_eq!(chat.session.diagnostics(), Default::default());
        assert_eq!(chat.sources[&0].model.provider, Provider::Claude);
        assert_eq!(chat.sources[&1].model.provider, Provider::Codex);
        assert!(chat.sources.values().all(|s| s.session.is_none()));
        let turns = chat.session.turns();
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[0].prompt.as_deref(),
            Some("[Attachment not imported]")
        );
        assert!(turns[0].pictures.is_empty());
        assert_eq!(turns[0].state, TurnState::Finished(Outcome::Interrupted));
        let steps = &turns[0].items;
        assert_eq!(steps.len(), 5);
        let shell = tool(&steps[0]);
        assert_eq!(shell.name, "Shell");
        assert_eq!(
            shell.input,
            ToolInput::Complete(serde_json::json!({"command":"cargo test"}))
        );
        assert!(!shell.result.as_ref().unwrap().is_error);
        assert_eq!(steps[1].content, ItemContent::Text("progress".into()));
        let edit = tool(&steps[2]);
        assert_eq!(edit.files(), ["main.rs"]);
        assert_eq!(edit.result.as_ref().unwrap().output, "+4 −2");
        assert_eq!(steps[3].content, ItemContent::Text("done".into()));
        assert_eq!(steps[4].state, BlockState::Aborted);
        assert!(tool(&steps[4]).result.is_none());
        assert_ne!(shell.call, tool(&steps[4]).call);
        assert_eq!(turns[1].prompt.as_deref(), Some("queued"));
        assert!(matches!(
            turns[1].state,
            TurnState::Finished(Outcome::Failed { .. })
        ));
        let steps = &turns[1].items;
        assert_eq!(steps.len(), 3);
        assert!(tool(&steps[0]).result.as_ref().unwrap().is_error);
        assert_eq!(steps[1].content, ItemContent::Text("answer".into()));
        let failed = tool(&steps[2]).result.as_ref().unwrap();
        assert!(failed.is_error);
        assert_eq!(failed.output, "Exit code 1");
        let saved = serde_json::to_string(&chat.session).unwrap();
        for private in [
            "HIDDEN_VALUE",
            "HIDDEN_RESULT",
            "ATTACHMENT_PATH",
            "SECRET_DIFF",
            "FOREIGN_WORK",
            "PRIVATE_REASONING",
            "DYNAMIC_INPUT",
            "DYNAMIC_OUTPUT",
            "ROLLED_BACK",
            "APPROVAL",
        ] {
            assert!(!saved.contains(private), "{private}");
        }
    }

    #[test]
    fn a_steer_keeps_the_work_on_each_side_even_when_timestamps_disagree() {
        let (home, root) = fixture(
            r#"
            UPDATE orchestration_v2_projection_threads SET payload_json='{}' WHERE thread_id='mix';
            UPDATE orchestration_v2_projection_runs SET status='cancelled',
                payload_json='{"startedAt":"2026-01-01T12:00:00Z"}' WHERE run_id='r2';
            INSERT INTO orchestration_v2_projection_runs VALUES ('mix','r3','b','codex','waiting','{}');
            INSERT INTO orchestration_v2_projection_messages VALUES
              ('mix','9','r1',9,'user','{"createdBy":"user","text":"steer"}'),
              ('mix','10','r3',10,'user','{"createdBy":"user","text":"pending"}');
            CREATE TABLE orchestration_v2_projection_turn_items(thread_id,run_id,ordinal,type,status,payload_json);
            INSERT INTO orchestration_v2_projection_turn_items VALUES
              ('mix','r1',1,'user_message','completed','{"messageId":"1"}'),
              ('mix','r1',2,'file_search','completed','{"pattern":"main.rs"}'),
              ('mix','r1',3,'assistant_message','completed','{"messageId":"3"}'),
              ('mix','r1',4,'user_message','completed','{"messageId":"9","inputIntent":"steer"}'),
              ('mix','r1',5,'web_search','completed','{"patterns":["sqlite"]}'),
              ('mix','r1',6,'assistant_message','completed','{"messageId":"4"}'),
              ('mix','r2',7,'user_message','completed','{"messageId":"2","inputIntent":"queued_turn"}'),
              ('mix','r2',8,'assistant_message','completed','{"messageId":"6"}'),
              ('mix','r3',9,'user_message','completed','{"messageId":"10"}'),
              ('mix','r3',10,'command_execution','running','{"input":"cargo build"}');
            "#,
        );
        let mut data = Data::default();
        read(home.path(), &[root], &mut data);
        assert!(data.errors.is_empty());
        let chat = data
            .threads
            .into_iter()
            .find(|t| t.id == "t3:mix")
            .unwrap()
            .into_record(Default::default(), &Default::default());
        let turns = chat.session.turns();
        assert_eq!(turns.len(), 4);
        assert_eq!(turns[0].prompt.as_deref(), Some("first"));
        assert_eq!(tool(&turns[0].items[0]).name, "Grep");
        assert_eq!(
            turns[0].items[1].content,
            ItemContent::Text("progress".into())
        );
        assert_eq!(turns[1].prompt.as_deref(), Some("steer"));
        assert_eq!(tool(&turns[1].items[0]).name, "Web search");
        assert_eq!(turns[1].items[1].content, ItemContent::Text("done".into()));
        assert_eq!(turns[2].prompt.as_deref(), Some("queued"));
        assert_eq!(turns[2].state, TurnState::Finished(Outcome::Interrupted));
        assert_eq!(turns[3].state, TurnState::Finished(Outcome::Abandoned));
        assert!(tool(&turns[3].items[0]).result.is_none());
        assert!(chat.resume(&chat.sources[&3].model).is_none());
        assert_eq!(chat.session.status(), Status::Exited);
    }

    #[test]
    fn a_foreign_provider_keeps_its_history_and_never_resumes_as_a_local_agent() {
        let (home, root) = fixture(
            r#"
            UPDATE orchestration_v2_projection_runs SET provider='acpRegistry',
            payload_json='{"modelSelection":{"model":"showcase"}}' WHERE run_id='r2';
            UPDATE orchestration_v2_projection_threads SET payload_json='{}' WHERE thread_id='mix';
        "#,
        );
        let file = home.path().join(".t3/userdata/statev2.sqlite");
        let before = fs::read(&file).unwrap();
        let mut data = Data::default();
        read(home.path(), std::slice::from_ref(&root), &mut data);
        let chat = data
            .threads
            .into_iter()
            .find(|chat| chat.id == "t3:mix")
            .unwrap();
        assert_eq!(chat.turns.len(), 2);
        assert_eq!(chat.turns[1].reply.text(), "answer");
        let imported = chat.into_record(Default::default(), &Default::default());
        let last = &imported.sources[&1];
        assert_eq!(
            last.external_author.as_deref(),
            Some("acpRegistry · showcase")
        );
        assert!(imported.model.is_none());
        assert!(imported.resume(&last.model).is_none());
        assert_eq!(fs::read(file).unwrap(), before);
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
        assert_eq!(first.reply.text(), "progress\n\ndone");
        assert_eq!(first.model.provider, Provider::Claude);
        assert_eq!(first.model.id.as_deref(), Some("opus"));
        assert!(first.session.is_none());
        let last = &mix.turns[1];
        assert_eq!(last.prompt, "queued");
        assert_eq!(last.reply.text(), "answer");
        assert_eq!(last.model.provider, Provider::Codex);
        assert_eq!(last.session.as_deref(), Some("new"));
        let old = &chat("t3:old").turns[0];
        assert_eq!(old.session.as_deref(), Some("legacy"));
        assert_eq!(old.model.id.as_deref(), Some("sonnet"));
        assert!(chat("t3:live").turns[0].session.is_none());
    }
}
