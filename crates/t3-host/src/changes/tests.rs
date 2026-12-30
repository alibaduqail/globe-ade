#![allow(clippy::disallowed_methods)]
use super::{MAX_PATCH, diff};
use crate::{Access, Fault, projection};
use globe_core::git::{self, Stop, Target};
use globe_engine::{
    archive::Worker,
    engine::{Engine, Space, ThreadHandle},
    history::{Record, Source, Visibility},
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

struct Fixture {
    space: Space,
    engine: Engine,
    handle: ThreadHandle,
    stores: PathBuf,
    _folder: tempfile::TempDir,
}

impl Fixture {
    fn new(turns: &[(&str, &str)]) -> Self {
        Self::capture(turns, false)
    }

    fn capture(turns: &[(&str, &str)], nested: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        git::init(&project).unwrap();
        let profile = root.join("profile");
        let stores = profile.join("kept");
        let worker = Worker::start(profile);
        let mut record = Record::new(project.clone());
        // Imported turns have a fixed checkpoint ref. A draft needs its real ID for archive writes.
        if !turns.is_empty() {
            record.id = "test-thread".into();
        }
        let copy = worker.archive.worktree_root(&record);
        let stop = Stop::default();
        let tree = git::create(&project, &copy, "review", None, &stop).unwrap();
        record = record.in_worktree(tree.clone());
        let target = Target {
            project: project.clone(),
            root: copy,
            tree,
        };
        let file = target.root.join("page");
        let child = nested.then(|| {
            let project = target.project.join("api");
            fs::create_dir(&project).unwrap();
            git::init(&project).unwrap();
            let repo = git::NestedWorktree::plan(&target, &project).unwrap();
            repo.create(&stop).unwrap();
            repo.target().root.join("api.txt")
        });
        for (index, (before, after)) in turns.iter().enumerate() {
            fs::write(&file, before).unwrap();
            let start = git::keep(&target, &stores, &record.id, true, &stop).unwrap();
            fs::write(&file, after).unwrap();
            if let Some(child) = &child {
                fs::write(child, format!("child {index}\n")).unwrap();
            }
            let end = git::keep(&target, &stores, &record.id, false, &stop).unwrap();
            record
                .session
                .import_exchange(format!("Prompt {index}"), "Done".into());
            record.sources.insert(
                index,
                Source {
                    kept: Some(start),
                    after: Some(end),
                    ..Source::default()
                },
            );
        }
        if !turns.is_empty() {
            fs::write(file, "Private later checkout\n").unwrap();
        }
        let space = Space {
            root: project,
            name: "Project".into(),
            model: Default::default(),
            symbol: String::new(),
            colors: (0, 0),
            instructions: None,
        };
        let engine = Engine::new(Some(worker));
        let handle = engine.adopt(record, space.model.clone());
        Self {
            space,
            engine,
            handle,
            stores,
            _folder: folder,
        }
    }

    fn patch(&self, from: usize, to: usize) -> Result<Value, Fault> {
        let payload = json!({"threadId":self.handle.id(),"fromTurnCount":from,"toTurnCount":to});
        diff(&self.handle, &self.space, payload, false, &Stop::default())
    }

    fn projection(&self, changes: bool) -> Value {
        projection::detail(
            &self.handle,
            &self.space,
            Access {
                changes,
                ..Access::default()
            },
        )
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

#[test]
fn projected_ordinals_select_saved_turns_and_preserve_intervening_edits() {
    let data = Fixture::new(&[
        ("start\n", "first\n"),
        ("manual edit\n", "second\n"),
        ("other edit\n", "third\n"),
    ]);
    let hidden = data.projection(false);
    assert_eq!(hidden["checkpoints"], json!([]));
    assert_eq!(hidden["checkpointScopes"], json!([]));
    assert!(hidden["runs"][0]["checkpointId"].is_null());
    let shown = data.projection(true);
    let scope = &shown["checkpointScopes"][0];
    assert_eq!(scope["kind"], "root_run");
    assert_eq!(scope["cwd"], shown["thread"]["worktreePath"]);
    assert_eq!(shown["checkpoints"].as_array().unwrap().len(), 4);
    assert!(shown["checkpoints"][0]["appRunOrdinal"].is_null());
    for i in 0..3 {
        let cp = &shown["checkpoints"][i + 1];
        let run = &shown["runs"][i];
        assert_eq!(cp["status"], "ready");
        assert_eq!(cp["scopeId"], scope["id"]);
        assert_eq!(cp["appRunOrdinal"], i + 1);
        assert_eq!(cp["nodeId"], run["rootNodeId"]);
        assert_eq!(cp["nodeId"], shown["nodes"][i]["id"]);
        assert_eq!(cp["runId"], run["id"]);
        assert_eq!(cp["id"], run["checkpointId"]);
        assert_eq!(
            cp["ref"],
            format!(
                "refs/t3/orchestration-v2/checkpoints/NTAxMDhkODNjYTljODYzM2JlM2NkNjQ4ZDJkZDg5ODY/ordinal/{}",
                i + 1
            )
        );
    }
    assert!(!shown.to_string().contains("Private"));
    let single = data.patch(1, 2).unwrap();
    assert!(
        single["diff"]
            .as_str()
            .unwrap()
            .contains("\n-manual edit\n+second\n")
    );
    let range = data.patch(1, 3).unwrap();
    assert!(
        range["diff"]
            .as_str()
            .unwrap()
            .contains("\n-first\n+third\n")
    );
    let full = diff(
        &data.handle,
        &data.space,
        json!({"threadId":"test-thread","toTurnCount":3}),
        true,
        &Stop::default(),
    )
    .unwrap();
    assert_eq!(full, data.patch(0, 3).unwrap());
    assert!(
        full["diff"]
            .as_str()
            .unwrap()
            .contains("\n-start\n+third\n")
    );
    assert_eq!(data.patch(1, 1).unwrap()["diff"], "");
}

#[test]
fn a_missing_side_is_never_supplied_by_another_turn_or_the_working_tree() {
    let data = Fixture::new(&[("zero\n", "one\n"), ("two\n", "three\n")]);
    data.handle.desk_with(|thread| {
        thread.record_mut().sources.get_mut(&0).unwrap().after = None;
    });
    let view = data.projection(true);
    assert!(view["runs"][0]["checkpointId"].is_null());
    assert_eq!(view["checkpoints"].as_array().unwrap().len(), 1);
    assert_eq!(view["checkpoints"][0]["appRunOrdinal"], 2);
    assert_eq!(data.patch(0, 1), Err(Fault::Unavailable));
    assert!(
        data.patch(1, 2).unwrap()["diff"]
            .as_str()
            .unwrap()
            .contains("-two\n+three")
    );
    data.handle.desk_with(|thread| {
        thread.record_mut().sources.get_mut(&1).unwrap().kept = None;
    });
    assert_eq!(data.patch(1, 2), Err(Fault::Unavailable));
    assert_eq!(data.projection(true)["checkpoints"], json!([]));
    // Both outer endpoints are still available.
    assert!(
        data.patch(0, 2).unwrap()["diff"]
            .as_str()
            .unwrap()
            .contains("-zero\n+three")
    );
    fs::remove_dir_all(&data.stores).unwrap();
    assert_eq!(data.patch(0, 2), Err(Fault::Unavailable));
    assert!(!data.stores.exists());
}

#[test]
fn a_diff_must_belong_to_the_current_open_thread_and_selected_project() {
    let mut data = Fixture::new(&[("one\n", "two\n")]);
    let ok = json!({"threadId":data.handle.id(),"fromTurnCount":0,"toTurnCount":1});
    let stop = Stop::default();
    let query = |payload| diff(&data.handle, &data.space, payload, false, &stop);
    assert_eq!(
        query(json!(["test-thread", 0, 1, true])),
        Err(Fault::Invalid)
    );
    for (field, value) in [
        ("ref", json!("HEAD")),
        ("cwd", json!("/tmp")),
        ("ignoreWhitespace", Value::Null),
        ("toTurnCount", json!(-1)),
        ("fromTurnCount", json!(2)),
        ("toTurnCount", json!(0.5)),
    ] {
        let mut bad = ok.clone();
        bad[field] = value;
        assert_eq!(query(bad), Err(Fault::Invalid));
    }
    let mut wrong = ok.clone();
    wrong["threadId"] = json!("other");
    assert_eq!(query(wrong), Err(Fault::Missing));
    assert_eq!(
        diff(&data.handle, &data.space, ok.clone(), true, &stop),
        Err(Fault::Invalid)
    );
    assert_eq!(data.patch(0, 2), Err(Fault::Unavailable));
    stop.now();
    assert!(query(ok).is_err());
    let project = data.space.root.clone();
    data.space.root = project.join("other");
    assert_eq!(data.patch(0, 1), Err(Fault::Missing));
    data.space.root = project;
    data.handle
        .desk_with(|thread| thread.record_mut().visibility = Visibility::Archived);
    assert_eq!(data.patch(0, 1), Err(Fault::Missing));
    data.handle.close();
    assert_eq!(data.patch(0, 1), Err(Fault::Missing));
}

#[test]
fn ignore_whitespace_defaults_to_true_and_can_be_disabled() {
    let data = Fixture::new(&[("two words\n", "two   words\n")]);
    assert_eq!(data.patch(0, 1).unwrap()["diff"], "");
    let payload = json!({"threadId":data.handle.id(),"toTurnCount":1,"ignoreWhitespace":false});
    let response = diff(&data.handle, &data.space, payload, true, &Stop::default()).unwrap();
    assert!(
        response["diff"]
            .as_str()
            .unwrap()
            .contains("-two words\n+two   words")
    );
}

#[test]
fn consecutive_checkpoints_link_within_each_repository_and_share_one_patch_limit() {
    let large = "z".repeat(MAX_PATCH - 128);
    let data = Fixture::capture(&[("a\n", "b\n"), ("b\n", &large)], true);
    let shown = data.projection(true);
    let checkpoints = shown["checkpoints"].as_array().unwrap();
    assert_eq!(checkpoints.len(), 6);
    for scope in shown["checkpointScopes"].as_array().unwrap() {
        let in_scope: Vec<_> = checkpoints
            .iter()
            .filter(|cp| cp["scopeId"] == scope["id"])
            .collect();
        assert_eq!(in_scope.len(), 3);
        assert_eq!(in_scope[2]["parentCheckpointId"], in_scope[1]["id"]);
    }
    let patch = data.patch(1, 2).unwrap();
    let root = patch["diff"].as_str().unwrap();
    let child = patch["repositories"][0]["diff"]
        .as_str()
        .unwrap_or_default();
    assert!(root.len() + child.len() <= MAX_PATCH);
    assert!(root.ends_with(super::TRUNCATED) || child.ends_with(super::TRUNCATED));
}

#[test]
fn independent_checkpoints_show_only_private_checkouts_with_the_changes_grant() {
    use crate::{Shared, inspect::Read};
    use async_io::block_on;
    use globe_core::git::NestedWorktree;

    let data = Fixture::new(&[]);
    data.engine.set_spaces(vec![data.space.clone()]);
    data.engine.loaded(&data.space.root);
    let stop = Stop::default();
    let parent = data.handle.read(|thread| thread.target().unwrap());
    let source = data.space.root.with_file_name("tools");
    fs::create_dir(&source).unwrap();
    git::init(&source).unwrap();
    let settings = data.engine.archive().unwrap().root().join("spaces.json");
    fs::write(
        &settings,
        json!({"projects":[{"root": data.space.root, "profile":{"trackedRepositories":[source]}}]})
            .to_string(),
    )
    .unwrap();
    globe_testing::make_private(&settings);
    let plan = NestedWorktree::plan_independent(&parent, &source).unwrap();
    data.handle
        .add_independent_repository(&parent, &plan, &stop)
        .unwrap();
    let target = data.handle.read(|thread| thread.target().unwrap());
    let private = &plan.target().root;
    let nested = data.space.root.join("repos/api");
    fs::create_dir_all(&nested).unwrap();
    git::init(&nested).unwrap();
    let api = NestedWorktree::plan(&target, &nested).unwrap();
    api.create(&stop).unwrap();

    let id = data.handle.id();
    let file = private.join("tool.txt");
    fs::write(&file, "before\n").unwrap();
    let before = git::keep(&target, &data.stores, id, true, &stop).unwrap();
    fs::write(&file, "after\n").unwrap();
    fs::write(api.target().root.join("api.txt"), "nested\n").unwrap();
    let after = git::keep(&target, &data.stores, id, false, &stop).unwrap();
    fs::write(&file, "later edit\n").unwrap();
    data.handle.desk_with(|thread| {
        let record = thread.record_mut();
        record
            .session
            .import_exchange("Update both".into(), "Done".into());
        record.sources.insert(
            0,
            Source {
                kept: Some(before),
                after: Some(after),
                ..Source::default()
            },
        );
    });

    let mut shared = Shared::new(data.engine.clone(), data.space.id(), Access::default(), 0);
    let query = |shared: &Shared| {
        let payload = json!({"threadId":id, "fromTurnCount":0, "toTurnCount":1});
        block_on(Read::Turn.run(shared, data.space.clone(), payload, None))
    };
    let hidden = block_on(projection::load(&shared, id)).unwrap();
    assert_eq!(hidden["checkpointScopes"], json!([]));
    assert_eq!(hidden["checkpoints"], json!([]));
    assert!(!hidden.to_string().contains("repos/tools"));
    assert_eq!(query(&shared), Err(Fault::Denied));

    shared.access.changes = true;
    let shown = block_on(projection::load(&shared, id)).unwrap();
    let patch = query(&shared).unwrap();
    for value in [&hidden, &shown, &patch] {
        assert!(!value.to_string().contains(source.to_str().unwrap()));
    }
    let scopes = shown["checkpointScopes"].as_array().unwrap();
    let repositories = patch["repositories"].as_array().unwrap();
    assert_eq!(repositories.len(), 2);
    for (name, path, file, change) in [
        ("repos/tools", private, "tool.txt", "-before\n+after"),
        ("repos/api", &nested, "api.txt", "+nested"),
    ] {
        let scope = scopes.iter().find(|row| row["label"] == name).unwrap();
        assert_eq!(
            scope["cwd"],
            json!(target.root.join(&target.tree.subdir).join(name))
        );
        assert_eq!(scope["repositoryPath"], json!(path));
        let repository = repositories.iter().find(|row| row["name"] == name).unwrap();
        assert_eq!(repository["repositoryPath"], scope["repositoryPath"]);
        assert_eq!(repository["relativePath"], name);
        let diff = repository["diff"].as_str().unwrap();
        assert!(diff.contains(file) && diff.contains(change));
    }
    assert_eq!(patch["diff"], "");
    assert!(!patch.to_string().contains("later edit"));
    fs::rename(private, target.root.join("moved")).unwrap();
    assert_eq!(query(&shared), Err(Fault::Unavailable));
}

#[test]
fn oversized_utf8_patches_end_with_the_protocol_marker_within_the_limit() {
    let large = "🟠".repeat(MAX_PATCH / 4 + 32);
    let data = Fixture::new(&[("small\n", &large)]);
    let patch = data.patch(0, 1).unwrap();
    let patch = patch["diff"].as_str().unwrap();
    assert!((MAX_PATCH - 3..=MAX_PATCH).contains(&patch.len()));
    assert!(patch.ends_with("\n\n[truncated]"));
    assert!(!patch.contains('�'));
}
