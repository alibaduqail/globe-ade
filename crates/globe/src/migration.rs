use crate::{
    accounts::Provider,
    archive::Archive,
    history::{History, Origin, Record, Source, millis},
    models::Model,
    spaces::Profile,
};
use globe_core::session::{Event, ImportedItem, Outcome, SessionId};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::SystemTime,
};
use uuid::Uuid;

mod native;
mod t3;

#[derive(Default)]
struct Data {
    profiles_only: bool,
    threads: Vec<Thread>,
    profiles: BTreeMap<PathBuf, Profile>,
    errors: Vec<&'static str>,
}

struct Thread {
    id: String,
    root: PathBuf,
    title: String,
    updated_ms: i64,
    pinned: bool,
    archived: bool,
    branch: Option<String>,
    cwd: Option<PathBuf>,
    turns: Vec<Exchange>,
    native_ids: Vec<(Provider, String)>,
}

struct Exchange {
    external_author: Option<String>,
    prompt: String,
    reply: Reply,
    model: Model,
    session: Option<String>,
}

enum Reply {
    Text(String),
    Timeline {
        items: Vec<ImportedItem>,
        outcome: Outcome,
    },
}

impl Reply {
    fn append(&mut self, text: &str) {
        let last = match self {
            Self::Text(reply) => reply,
            Self::Timeline { items, .. } => match items.last_mut() {
                Some(ImportedItem::Text(reply)) => reply,
                _ => {
                    items.push(ImportedItem::Text(text.to_owned()));
                    return;
                }
            },
        };
        if !last.is_empty() {
            last.push_str("\n\n");
        }
        last.push_str(text);
    }

    #[cfg(test)]
    fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Timeline { items, .. } => match items.as_slice() {
                [ImportedItem::Text(text)] => text,
                [] => "",
                _ => panic!("expected a text-only reply"),
            },
        }
    }
}

fn query(file: &Path, sql: &str) -> Result<Vec<Value>, ()> {
    let bytes = crate::discovery::read_sqlite(file, sql, "-json")?;
    if bytes.is_empty() {
        return Ok(vec![]);
    }
    serde_json::from_slice(&bytes).map_err(|_| ())
}

fn query_json_lines(file: &Path, sql: &str) -> Result<Vec<Value>, ()> {
    let bytes = crate::discovery::read_sqlite(file, sql, "-list")?;
    serde_json::Deserializer::from_slice(&bytes)
        .into_iter()
        .collect::<Result<_, _>>()
        .map_err(|_| ())
}

fn timestamp(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>()
        .map_or(0, |date| date.as_millisecond())
}

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub history: bool,
    pub organization: bool,
    pub models: bool,
    pub worktrees: bool,
    pub names: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            history: true,
            organization: true,
            models: true,
            worktrees: true,
            names: true,
        }
    }
}

#[derive(Default)]
pub(crate) struct Report {
    pub profiles: BTreeMap<PathBuf, Profile>,
    pub imported: usize,
    /// Chats that Globe had already.
    pub known: usize,
    pub errors: Vec<&'static str>,
}

pub(crate) fn run(
    home: &Path,
    storage: PathBuf,
    roots: &[PathBuf],
    options: Options,
    progress: impl Fn(&'static str),
) -> Report {
    if !options.history && !options.models && !options.names {
        return Report::default();
    }
    let mut data = Data {
        profiles_only: !options.history,
        ..Data::default()
    };
    t3::read(home, roots, &mut data);
    progress("Checking Claude Code and Codex…");
    native::read(home, roots, &mut data);
    progress("Saving projects and threads…");
    persist(data, &storage, roots, options)
}

/// Import only the explicitly provided database. The CLI never scans the
/// caller's native agent histories or borrows a session from a different source.
pub(crate) fn from_t3(file: &Path, storage: &Path, roots: &[PathBuf]) -> Report {
    let mut data = Data::default();
    if t3::load(file, roots, &mut data).is_err() {
        data.errors.push("T3 Code");
    }
    persist(data, storage, roots, Options::default())
}

type NativeId = (Provider, Uuid);

fn native_id(provider: Provider, id: &str) -> Option<NativeId> {
    Some((provider, Uuid::try_parse(id).ok()?))
}

#[derive(Default)]
struct Imports {
    t3: HashSet<NativeId>,
    native: HashSet<NativeId>,
    saved: HashSet<String>,
    deleted: HashSet<String>,
}

impl Imports {
    fn by_project(threads: &[Thread]) -> HashMap<PathBuf, Self> {
        let mut projects = HashMap::<PathBuf, Self>::new();
        for thread in threads.iter().filter(|t| !t.turns.is_empty()) {
            let project = projects.entry(thread.root.clone()).or_default();
            if thread.is_t3() {
                project.t3.extend(thread.identities());
            }
        }
        projects
    }

    fn include(&mut self, record: Record) {
        self.saved.insert(record.id);
        let ids = if record.origin.as_ref().is_some_and(|origin| origin.t3) {
            &mut self.t3
        } else {
            &mut self.native
        };
        if let Some(origin) = record.origin {
            ids.extend(
                origin
                    .native_ids
                    .iter()
                    .filter_map(|(p, id)| native_id(*p, id)),
            );
        }
        ids.extend(record.sources.values().filter_map(|source| {
            native_id(source.model.provider, source.session.as_ref()?.as_str())
        }));
    }

    fn contains(&self, id: NativeId, t3: bool) -> bool {
        // Different T3 threads can refer to the same native session.
        self.native.contains(&id) || (!t3 && self.t3.contains(&id))
    }
}

fn persist(mut data: Data, storage: &Path, roots: &[PathBuf], options: Options) -> Report {
    let history = History::new(storage.to_owned());
    let mut report = Report {
        errors: data.errors,
        ..Report::default()
    };
    data.threads
        .retain(|thread| roots.contains(&thread.root) && !thread.turns.is_empty());
    let mut imports = Imports::by_project(&data.threads);
    if options.history {
        let projects = imports.len();
        imports.retain(|root, project| {
            let Ok(deleted) = Archive::deleted_ids(storage, root) else {
                return false;
            };
            project.deleted = deleted;
            let Ok(listing) = history.list(root) else {
                return false;
            };
            for record in listing.records {
                project.include(record);
            }
            true
        });
        if imports.len() < projects {
            report.errors.push("Globe storage");
        }
    }
    data.threads
        .sort_by_key(|thread| std::cmp::Reverse(thread.updated_ms));
    let mut latest = HashSet::new();
    for thread in data.threads {
        let profile = data.profiles.entry(thread.root.clone()).or_default();
        if latest.insert(thread.root.clone())
            && profile.model == Model::default()
            && let Some(last) = thread.turns.last()
            && last.external_author.is_none()
        {
            profile.model = last.model.clone();
        }
        if !options.history || (thread.archived && !options.organization) {
            continue;
        }
        let Some(project) = imports.get_mut(&thread.root) else {
            continue;
        };
        // Early Globe builds keyed imports globally. Match those IDs only in
        // this project, even if the local copy no longer has a resumable session.
        if project.saved.contains(&thread.legacy_id())
            || thread
                .identities()
                .any(|id| project.contains(id, thread.is_t3()))
        {
            report.known += 1;
            continue;
        }
        let record = thread.into_record(options, &project.deleted);
        match history.import(&record) {
            Ok(true) => {
                project.include(record);
                report.imported += 1;
            }
            Ok(false) => report.known += 1,
            Err(_) if !report.errors.contains(&"Globe storage") => {
                report.errors.push("Globe storage")
            }
            Err(_) => {}
        }
    }
    for (root, mut profile) in data.profiles {
        if !options.names {
            profile.name.clear();
            profile.symbol.clear();
        }
        if !options.models || profile.model.validate().is_err() {
            profile.model = Model::default();
        }
        report.profiles.insert(root, profile);
    }
    report
}

impl Thread {
    fn legacy_id(&self) -> String {
        Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("globe/import/{}", self.id).as_bytes(),
        )
        .to_string()
    }

    fn is_t3(&self) -> bool {
        self.id.starts_with("t3:")
    }

    fn identities(&self) -> impl Iterator<Item = NativeId> + '_ {
        self.native_ids
            .iter()
            .filter_map(|(p, id)| native_id(*p, id))
    }

    fn into_record(self, options: Options, deleted: &HashSet<String>) -> Record {
        let t3 = self.is_t3();
        let mut record = Record::new(self.root);
        record.updated_ms = match u64::try_from(self.updated_ms) {
            Ok(known @ 1..) => known,
            _ => millis(SystemTime::now()),
        };
        // The engine indexes threads by UUID across all projects. A T3 thread
        // can move to another project without losing its server-side ID.
        let project = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            record.project.as_os_str().as_encoded_bytes(),
        );
        let mut id = Uuid::new_v5(&project, self.id.as_bytes());
        record.id = id.to_string();
        // Retry the same import under the first ID that wasn't permanently deleted.
        while deleted.contains(&record.id) {
            id = Uuid::new_v5(&id, b"reimport");
            record.id = id.to_string();
        }
        record.title = self
            .title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect();
        if record.title.is_empty() {
            record.title = "Imported chat".into();
        }
        record.pinned = options.organization && self.pinned;
        record.settled = self.archived;
        let mut origin = Origin {
            t3,
            native_ids: self
                .native_ids
                .into_iter()
                .filter(|(_, id)| Uuid::try_parse(id).is_ok())
                .collect(),
            updated_ms: self.updated_ms,
            turns: self.turns.len(),
            branch: None,
            linked_root: None,
        };
        let mut resumable = true;
        if options.worktrees {
            origin.branch = self.branch;
        }
        if let Some(cwd) = self.cwd.filter(|cwd| *cwd != record.project) {
            if options.worktrees
                && cwd.is_absolute()
                && let Ok(target) =
                    globe_core::git::linked_target(&record.project, &cwd, origin.branch.as_deref())
            {
                origin.linked_root = Some(target.root);
                record = record.in_worktree(target.tree);
            } else {
                resumable = false;
            }
        }
        record.origin = Some(origin);
        for (i, exchange) in self.turns.into_iter().enumerate() {
            let model = exchange.model;
            let session = exchange
                .session
                .filter(|s| resumable && Uuid::try_parse(s).is_ok())
                .map(SessionId::new);
            let resolved = model.id.clone().unwrap_or_default();
            match exchange.reply {
                Reply::Text(text) => record.session.import_exchange(exchange.prompt, text),
                Reply::Timeline { items, outcome } => {
                    record.session.import_turn(exchange.prompt, items, outcome)
                }
            }
            record.sources.insert(
                i,
                Source {
                    external_author: exchange.external_author,
                    model,
                    session,
                    resolved,
                    ..Source::default()
                },
            );
        }
        if let Some(source) = record.sources.values().next_back()
            && options.models
            && source.external_author.is_none()
            && source.model.validate().is_ok()
        {
            record.model = Some(source.model.clone());
        }
        record.session.apply(Event::ProcessExited { code: Some(0) });
        record
    }
}

#[cfg(test)]
mod tests {
    use super::{Data, Exchange, History, Model, Options, Provider, Thread, persist};
    use globe_core::session::{ItemContent, Status};
    use std::path::Path;

    const SESSION: &str = "11111111-1111-4111-8111-111111111111";

    fn fixture(root: &Path) -> Data {
        let thread = |id: &str| Thread {
            id: id.into(),
            root: root.into(),
            title: "Project cleanup".into(),
            updated_ms: 1712345678000,
            pinned: true,
            archived: false,
            branch: Some("dev".into()),
            cwd: None,
            native_ids: vec![(Provider::Codex, SESSION.into())],
            turns: vec![Exchange {
                external_author: None,
                prompt: "What changed?".into(),
                reply: super::Reply::Text("Updated the tests.".into()),
                model: Model {
                    provider: Provider::Codex,
                    id: Some("fixture".into()),
                    backend: None,
                },
                session: Some(SESSION.into()),
            }],
        };
        Data {
            threads: vec![thread("codex:1"), thread("t3:1")],
            ..Data::default()
        }
    }

    #[test]
    fn a_chat_that_was_archived_elsewhere_comes_settled() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let history = History::new(temp.path().into());
        let mut data = fixture(&project);
        data.threads.truncate(1);
        data.threads[0].archived = true;
        let projects = std::slice::from_ref(&project);
        assert_eq!(
            persist(data, temp.path(), projects, Options::default()).imported,
            1
        );
        assert!(history.load(&project).unwrap()[0].settled);
    }

    #[test]
    fn overlapping_histories_keep_one_private_snapshot_and_preserve_local_edits() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let history = History::new(temp.path().into());
        let run = || {
            persist(
                fixture(&project),
                temp.path(),
                std::slice::from_ref(&project),
                Options::default(),
            )
        };
        let result = run();
        assert_eq!(result.imported, 1);
        assert_eq!(result.profiles[&project].model.provider, Provider::Codex);
        let mut saved = history.load(&project).unwrap().remove(0);
        assert!(saved.pinned && !saved.settled);
        assert_eq!(saved.session.status(), Status::Exited);
        assert!(saved.session.requests().is_empty());
        let turn = &saved.session.turns()[0];
        assert_eq!(turn.prompt.as_deref(), Some("What changed?"));
        assert_eq!(
            turn.items[0].content,
            ItemContent::Text("Updated the tests.".into())
        );
        assert_eq!(
            saved
                .resume(saved.model.as_ref().unwrap())
                .unwrap()
                .session
                .as_str(),
            SESSION
        );
        assert!(saved.resume(&Model::default()).is_none());
        saved.title = "My local edit".into();
        history.save(&saved).unwrap();
        assert_eq!(run().imported, 0);
        let records = history.load(&project).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, "My local edit");
    }

    fn import_in_stages(first: &str, second: &str) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let history = History::new(temp.path().into());
        let import = |source: &str| {
            let mut data = fixture(&project);
            data.threads.retain(|t| t.id.starts_with(source));
            persist(
                data,
                temp.path(),
                std::slice::from_ref(&project),
                Options::default(),
            )
        };
        assert_eq!(import(first).imported, 1);
        let mut saved = history.load(&project).unwrap().remove(0);
        saved.title = "Renamed locally".into();
        history.save(&saved).unwrap();
        assert_eq!(import(second).imported, 0);
        let records = history.load(&project).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, "Renamed locally");
    }

    #[test]
    fn later_native_import_recognizes_a_saved_t3_chat() {
        import_in_stages("t3:", "codex:");
    }

    #[test]
    fn later_t3_import_recognizes_a_saved_native_chat() {
        import_in_stages("codex:", "t3:");
    }

    #[test]
    fn starting_fresh_keeps_all_native_aliases_and_the_t3_thread_id() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let roots = std::slice::from_ref(&project);
        let history = History::new(temp.path().into());
        let import = |data| persist(data, temp.path(), roots, Options::default()).imported;
        let mut data = fixture(&project);
        let other = "12345678-1234-4567-89ab-123456789abc";
        data.threads[1]
            .native_ids
            .push((Provider::Claude, other.to_uppercase()));
        assert_eq!(import(data), 1);
        let mut saved = history.load(&project).unwrap().remove(0);
        saved.sources.get_mut(&0).unwrap().session = None;
        history.save(&saved).unwrap();

        let mut later = fixture(&project);
        later.threads[1].native_ids.clear();
        let mut claude = fixture(&project).threads.remove(0);
        claude.id = format!("claude:{other}");
        claude.native_ids = vec![(Provider::Claude, other.into())];
        claude.turns[0].model.provider = Provider::Claude;
        claude.turns[0].session = Some(other.into());
        later.threads.push(claude);
        assert_eq!(import(later), 0);
        let records = history.load(&project).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].resume(saved.model.as_ref().unwrap()).is_none());
    }

    #[test]
    fn a_t3_chat_in_two_projects_keeps_separate_threads_in_either_import_order() {
        for reverse in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let project = temp.path().canonicalize().unwrap();
            let history = History::new(project.clone());
            let mut roots = [project.join("a"), project.join("b")];
            if reverse {
                roots.reverse();
            }
            let import = |root: &Path| {
                let mut data = fixture(root);
                data.threads[1].turns[0].reply = super::Reply::Text(root.display().to_string());
                persist(data, temp.path(), &roots, Options::default())
            };
            let engine = globe_engine::engine::Engine::new(None);
            for root in &roots {
                assert_eq!(import(root).imported, 1);
                let mut saved = history.load(root).unwrap().remove(0);
                saved.title = "Renamed locally".into();
                history.save(&saved).unwrap();
                assert_eq!(import(root).imported, 0);
                let mut records = history.load(root).unwrap();
                assert_eq!(records.len(), 1);
                let opened = engine.adopt(records.remove(0), Model::default()).record();
                assert_eq!(&opened.project, root);
                assert_eq!(opened.title, "Renamed locally");
                assert_eq!(
                    opened.session.turns()[0].items[0].content,
                    ItemContent::Text(root.display().to_string())
                );
            }
            engine.shutdown();
        }
    }

    #[test]
    fn an_older_t3_id_only_matches_in_its_own_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let other = project.join("other");
        let history = History::new(project.clone());
        let mut saved = fixture(&project)
            .threads
            .remove(1)
            .into_record(Options::default(), &Default::default());
        saved.id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, b"globe/import/t3:1").to_string();
        saved.title = "My earlier edit".into();
        saved.sources.get_mut(&0).unwrap().session = None;
        history.save(&saved).unwrap();
        let mut data = fixture(&project);
        data.threads.extend(fixture(&other).threads);
        let roots = [project.clone(), other.clone()];
        assert_eq!(
            persist(data, temp.path(), &roots, Options::default()).imported,
            1
        );
        let records = history.load(&project).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, saved.title);
        assert_eq!(records[0].id, saved.id);
        assert_ne!(history.load(&other).unwrap()[0].id, saved.id);
    }

    #[test]
    fn a_legacy_native_id_still_matches_after_starting_fresh() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let history = History::new(temp.path().into());
        let mut data = fixture(&project);
        data.threads.truncate(1);
        let mut saved = fixture(&project)
            .threads
            .remove(0)
            .into_record(Options::default(), &Default::default());
        saved.id =
            uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, b"globe/import/codex:1").to_string();
        saved.origin = None;
        saved.sources.get_mut(&0).unwrap().session = None;
        saved.title = "Local title".into();
        history.save(&saved).unwrap();
        let report = persist(
            data,
            temp.path(),
            std::slice::from_ref(&project),
            Options::default(),
        );
        assert_eq!((report.imported, report.known), (0, 1));
        let kept = history.load(&project).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].title, "Local title");
        assert!(kept[0].resume(&saved.sources[&0].model).is_none());
    }

    #[test]
    fn matching_session_ids_keep_distinct_projects_providers_and_t3_chats() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let other = project.join("other");
        let history = History::new(temp.path().into());
        let mut data = fixture(&project);
        let mut codex = fixture(&other).threads.remove(0);
        codex.id = format!("codex:{SESSION}");
        let mut claude = fixture(&project).threads.remove(0);
        claude.id = format!("claude:{SESSION}");
        claude.native_ids[0].0 = Provider::Claude;
        claude.turns[0].model.provider = Provider::Claude;
        data.threads.extend([codex, claude]);
        let roots = [project.clone(), other.clone()];
        assert_eq!(
            persist(data, temp.path(), &roots, Options::default()).imported,
            3
        );
        assert_eq!(history.load(&project).unwrap().len(), 2);
        assert_eq!(history.load(&other).unwrap().len(), 1);

        let moved = fixture(&other);
        let from = fixture(&project);
        let first = from
            .threads
            .into_iter()
            .nth(1)
            .unwrap()
            .into_record(Options::default(), &Default::default());
        let second = moved
            .threads
            .into_iter()
            .nth(1)
            .unwrap()
            .into_record(Options::default(), &Default::default());
        assert_ne!(first.id, second.id, "project-scoped thread keys");

        let mut later = fixture(&project);
        later.threads[1].id = "t3:another".into();
        assert_eq!(
            persist(later, temp.path(), &roots, Options::default()).imported,
            1
        );
        assert_eq!(history.load(&project).unwrap().len(), 3);
    }

    #[test]
    fn older_globe_chats_are_recognized_by_their_turn_sources() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let history = History::new(temp.path().into());
        let mut saved = fixture(&project)
            .threads
            .remove(0)
            .into_record(Options::default(), &Default::default());
        saved.origin = None;
        saved.id = uuid::Uuid::new_v4().to_string();
        history.save(&saved).unwrap();
        let result = persist(
            fixture(&project),
            temp.path(),
            &[project],
            Options::default(),
        );
        assert_eq!(result.imported, 0);
    }

    #[test]
    fn options_and_missing_worktrees_do_not_reactivate_the_wrong_session() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonicalize().unwrap();
        let history = History::new(temp.path().into());
        let mut data = fixture(&project);
        data.threads[1].cwd = Some(project.join("missing"));
        let roots = std::slice::from_ref(&project);
        let result = persist(
            data,
            temp.path(),
            roots,
            Options {
                organization: false,
                models: false,
                ..Options::default()
            },
        );
        assert_eq!(result.imported, 1);
        let saved = history.load(&project).unwrap().remove(0);
        assert!(!saved.pinned);
        assert!(saved.worktree().is_none() && saved.model.is_none());
        assert!(saved.resume(&saved.sources[&0].model).is_none());
        let mut native = fixture(&project);
        native.threads.truncate(1);
        assert_eq!(
            persist(native, temp.path(), roots, Options::default()).imported,
            0
        );
        let mut data = fixture(&project);
        data.threads[1].id = "t3:2".into();
        assert_eq!(
            persist(
                data,
                temp.path(),
                roots,
                Options {
                    history: false,
                    ..Options::default()
                }
            )
            .imported,
            0
        );
    }

    #[test]
    #[ignore = "read only scan of installed app histories, no snapshots written"]
    fn installed_import_metadata() {
        let home = dirs::home_dir().unwrap();
        let roots: Vec<_> = crate::discovery::discover()
            .projects
            .into_iter()
            .map(|p| p.root)
            .collect();
        let mut data = Data::default();
        super::t3::read(&home, &roots, &mut data);
        super::native::read(&home, &roots, &mut data);
        for label in ["t3:", "codex:", "claude:"] {
            let threads: Vec<_> = data
                .threads
                .iter()
                .filter(|t| t.id.starts_with(label) && !t.turns.is_empty())
                .collect();
            let available = threads
                .iter()
                .filter(|t| t.turns.last().is_some_and(|turn| turn.session.is_some()))
                .count();
            println!(
                "{label} {} chats, {available} with session IDs",
                threads.len()
            );
        }
        assert!(data.errors.is_empty(), "{:?}", data.errors);
        assert!(data.threads.iter().any(|thread| !thread.turns.is_empty()));
    }
}
