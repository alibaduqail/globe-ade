use super::{Method, query};
use crate::{Access, Fault, Shared};
use async_io::block_on;
use globe_core::process::{Leftovers, Limit, capture};
use globe_engine::engine::{Engine, Space};
use serde_json::json;
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

fn git(root: &Path, args: &[&str]) -> String {
    let mut command = Command::new("/usr/bin/git");
    command
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@localhost",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = capture(
        &mut command,
        Duration::from_secs(10),
        Limit::Complete(64 * 1024),
        Leftovers::Stop,
        |_| false,
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "plain files in a disposable private repository"
)]
fn reads_are_scoped_to_the_granted_folder_and_only_report_local_git_data() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("sub");
    fs::create_dir(&project).unwrap();
    git(&root, &["init", "-b", "main"]);
    fs::write(project.join("notes.md"), "one\n").unwrap();
    fs::write(root.join("foreign.txt"), "other\n").unwrap();
    git(&root, &["add", "--", "sub/notes.md", "foreign.txt"]);
    git(&root, &["commit", "-m", "Baseline"]);
    git(&root, &["branch", "feature"]);
    fs::write(project.join("notes.md"), "one\ntwo\n").unwrap();
    fs::write(root.join("foreign.txt"), "private\n").unwrap();
    fs::write(project.join(".gitattributes"), "*.md filter=fixture\n").unwrap();
    git(
        &root,
        &["config", "filter.fixture.clean", "touch filter-ran; cat"],
    );
    git(&root, &["config", "filter.fixture.required", "true"]);
    let space = Space {
        root: project.clone(),
        name: "Example".into(),
        symbol: "E".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    let engine = Engine::new(None);
    engine.set_spaces(vec![space.clone()]);
    let mut shared = Shared::new(
        engine.clone(),
        space.id(),
        Access {
            operate: true,
            ..Default::default()
        },
        0,
    );
    let params = json!({"cwd":project});
    assert_eq!(
        block_on(query(&shared, Method::Status, params.clone())),
        Err(Fault::Denied)
    );
    shared.access = Access {
        files: true,
        ..Default::default()
    };
    let ask = |method, payload| block_on(query(&shared, method, payload));
    assert_eq!(ask(Method::Status, json!({"cwd":root})), Err(Fault::Denied));
    assert_eq!(
        ask(
            Method::Status,
            json!({"cwd":project,"command":"unsupported"})
        ),
        Err(Fault::Invalid)
    );
    let status = ask(Method::Status, params.clone()).unwrap();
    assert_eq!(status["refName"], "main");
    assert_eq!(
        status["workingTree"]["files"],
        json!([{"path":"notes.md","insertions":1,"deletions":0}])
    );
    assert!(!status.to_string().contains("foreign"));
    assert!(!root.join("filter-ran").exists());
    assert!(!project.join("filter-ran").exists());
    let snapshot = ask(
        Method::SubscribeStatus,
        json!({"cwd":project,"includeRemote":false,"omitWorkingTreeFiles":true}),
    )
    .unwrap();
    assert_eq!(snapshot["_tag"], "snapshot");
    assert_eq!(snapshot["local"]["workingTree"]["files"], json!([]));
    assert_eq!(snapshot["local"]["workingTree"]["fileCount"], 1);
    assert_eq!(
        snapshot["local"]["workingTree"]["filesDigest"],
        status["workingTree"]["filesDigest"]
    );
    assert!(snapshot["remote"].is_null());
    assert!(ask(Method::Branch, params.clone()).unwrap().is_null());
    assert_eq!(
        ask(Method::SubscribeBranch, params).unwrap(),
        json!({"refName":"main","isRepo":true})
    );
    let first = ask(Method::ListRefs, json!({"cwd":project,"limit":1})).unwrap();
    assert_eq!(first["totalCount"], 2);
    assert_eq!(first["nextCursor"], 1);
    let matching = ask(
        Method::ListRefs,
        json!({"cwd":project,"query":"feat","refKind":"local"}),
    )
    .unwrap();
    assert_eq!(matching["refs"][0]["name"], "feature");
    assert!(!matching.to_string().contains(root.to_str().unwrap()));
    git(&root, &["remote", "add", "upstream", "."]);
    git(
        &root,
        &["update-ref", "refs/remotes/upstream/feature", "HEAD"],
    );
    git(
        &root,
        &[
            "symbolic-ref",
            "refs/remotes/upstream/HEAD",
            "refs/remotes/upstream/feature",
        ],
    );
    let refs = ask(
        Method::ListRefs,
        json!({"cwd":project,"includeMatchingRemoteRefs":true}),
    )
    .unwrap();
    assert_eq!(refs["hasPrimaryRemote"], true);
    assert_eq!(refs["totalCount"], 3);
    let rows = refs["refs"].as_array().unwrap();
    assert_eq!(rows[0]["name"], "main");
    assert_eq!(rows[0]["isDefault"], false);
    assert_eq!(rows[1]["name"], "feature");
    assert_eq!(rows[1]["isDefault"], true);
    assert_eq!(rows[2]["name"], "upstream/feature");
    assert_eq!(rows[2]["isDefault"], true);
    assert_eq!(rows[2]["remoteName"], "upstream");
    engine.shutdown();
}

#[allow(clippy::disallowed_methods, reason = "private disposable worktree")]
mod writes {
    use super::*;
    use crate::vcs::{Write, write};
    use serde_json::Value;
    use std::path::PathBuf;

    struct Repo {
        _dir: tempfile::TempDir,
        root: PathBuf,
        shared: Shared,
    }

    impl Repo {
        fn new() -> Self {
            let repo = Self::empty();
            let root = &repo.root;
            fs::write(root.join("one.txt"), "before\n").unwrap();
            fs::write(root.join("two.txt"), "untouched\n").unwrap();
            git(root, &["add", "--", "one.txt", "two.txt"]);
            git(root, &["commit", "-m", "Baseline"]);
            fs::write(root.join("one.txt"), "first\n").unwrap();
            fs::write(root.join("two.txt"), "second\n").unwrap();
            repo
        }
        fn empty() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            git(&root, &["init", "-b", "main"]);
            git(&root, &["config", "user.name", "Example Author"]);
            git(&root, &["config", "user.email", "author@example.invalid"]);
            git(&root, &["config", "commit.gpgSign", "false"]);
            let engine = Engine::new(None);
            let space = Space {
                root: root.clone(),
                name: "Test".into(),
                symbol: "T".into(),
                colors: (0, 0),
                model: Default::default(),
                instructions: None,
            };
            engine.set_spaces(vec![space.clone()]);
            let shared = Shared::new(
                engine,
                space.id(),
                Access {
                    git_write: true,
                    ..Default::default()
                },
                0,
            );
            Self {
                _dir: dir,
                root,
                shared,
            }
        }

        fn ask(&self, kind: Write, mut input: Value) -> Result<Vec<Value>, Fault> {
            if input.get("cwd").is_none() {
                input["cwd"] = json!(self.root);
            }
            block_on(write(&self.shared, kind, input))
        }

        fn preview(&self) -> Value {
            self.ask(Write::Preview, json!({})).unwrap().pop().unwrap()
        }
    }

    fn selection(view: &Value, id: &str, paths: &[&str]) -> Value {
        json!({"actionId":id,"revision":view["revision"],"expectedBranch":view["branch"],"filePaths":paths})
    }

    #[test]
    fn extra_checkout_requires_the_current_grant_for_each_read_preview_and_write() {
        use globe_core::{
            git::Workspace,
            runtime::repositories::{Approval, SharedRepository},
        };
        use globe_engine::{archive::Worker, history::Record};
        let project = Repo::new();
        let extra = Repo::new();
        let profile = tempfile::tempdir().unwrap();
        let space = project.shared.space().unwrap();
        let engine = Engine::new(Some(Worker::start(profile.path().to_owned())));
        engine.set_spaces(vec![space.clone()]);
        let thread = || {
            let mut record = Record::new(project.root.clone());
            record.session.import_exchange("Read".into(), "Done".into());
            engine.adopt(record, Default::default()).id().to_owned()
        };
        let id = thread();
        let other = thread();
        let mut shared = Shared::new(engine.clone(), space.id(), project.shared.access, 0);
        let approval =
            Approval::new(&project.root, &Workspace::repository(&extra.root).unwrap()).unwrap();
        let grant = SharedRepository::new(approval, true);
        let settings = profile.path().join("spaces.json");
        let save = |grants: Value| {
            fs::write(
                &settings,
                json!({"projects":[{"root":project.root,
                    "profile":{"trackedRepositories":[extra.root], "sharedRepositories":grants}
                }]})
                .to_string(),
            )
            .unwrap();
            globe_testing::make_private(&settings);
        };
        save(json!([grant]));
        let target = json!({"cwd":extra.root, "orbitRepositoryId":grant.id,
            "threadId":id, "projectId":space.id()});
        let read = |args| block_on(query(&shared, Method::Status, args));
        let status = read(target.clone()).unwrap();
        assert_eq!(
            status["orbitIndex"]["unstaged"],
            json!(["one.txt", "two.txt"])
        );
        assert_eq!(read(json!({"cwd":extra.root})), Err(Fault::Denied));
        for (key, value) in [
            ("cwd", json!(project.root)),
            ("threadId", json!("unknown")),
            ("projectId", json!("other")),
            ("orbitRepositoryId", json!("wrong")),
        ] {
            let mut wrong = target.clone();
            wrong[key] = value;
            assert_eq!(read(wrong), Err(Fault::Denied));
        }
        assert!(
            crate::files::select(
                &engine,
                &space,
                extra.root.to_str().unwrap(),
                &Default::default()
            )
            .is_err()
        );
        let mut stage = target.clone();
        stage.as_object_mut().unwrap().extend(
            selection(
                &json!({
                    "revision":status["orbitIndex"]["revision"],"branch":"main"
                }),
                "stage",
                &["one.txt"],
            )
            .as_object()
            .unwrap()
            .clone(),
        );
        stage["threadId"] = json!(other);
        assert_eq!(
            block_on(write(&shared, Write::Stage, stage.clone())),
            Err(Fault::Stale)
        );
        stage["threadId"] = json!(id);
        save(json!([]));
        assert_eq!(
            block_on(write(&shared, Write::Stage, stage.clone())),
            Err(Fault::Denied)
        );
        let mut reader = grant.clone();
        reader.write = false;
        save(json!([reader]));
        assert_eq!(read(target.clone()).unwrap()["orbitReadOnly"], true);
        assert_eq!(
            block_on(write(&shared, Write::Preview, target.clone())),
            Err(Fault::Denied)
        );
        assert_eq!(
            block_on(write(&shared, Write::Stage, stage.clone())),
            Err(Fault::Denied)
        );
        let replacement = SharedRepository::new(grant.approval.clone(), true);
        save(json!([replacement]));
        assert_eq!(read(target.clone()), Err(Fault::Denied));
        let mut commit = stage.clone();
        commit["orbitRepositoryId"] = json!(replacement.id);
        commit["action"] = json!("commit");
        commit["commitMessage"] = json!("Only the reviewed file");
        assert_eq!(
            block_on(write(&shared, Write::Commit, commit.clone())),
            Err(Fault::Stale)
        );
        let mut target = target;
        target["orbitRepositoryId"] = json!(replacement.id);
        read(target.clone()).unwrap();
        block_on(write(&shared, Write::Commit, commit)).unwrap();
        assert_eq!(git(&extra.root, &["show", "HEAD:one.txt"]), "first\n");
        assert_eq!(git(&extra.root, &["show", "HEAD:two.txt"]), "untouched\n");
        assert_eq!(git(&project.root, &["show", "HEAD:one.txt"]), "before\n");
        shared.access = Access {
            files: true,
            ..Default::default()
        };
        assert!(block_on(query(&shared, Method::ListRefs, target.clone())).is_ok());
        assert_eq!(
            block_on(write(&shared, Write::Stage, stage)),
            Err(Fault::Denied)
        );
        for root in [&project.root, &extra.root] {
            assert!(git(root, &["diff", "--cached", "--name-only"]).is_empty());
        }
        engine.shutdown();
    }

    #[test]
    fn first_commit_starts_with_an_empty_tree_but_an_existing_branch_requires_its_index() {
        let repo = Repo::empty();
        fs::write(repo.root.join("one.txt"), "First commit\n").unwrap();
        fs::write(repo.root.join("two.txt"), "later\n").unwrap();
        let status = block_on(query(
            &repo.shared,
            Method::Status,
            json!({"cwd":repo.root}),
        ))
        .unwrap();
        assert_eq!(
            status["orbitIndex"]["unstaged"],
            json!(["one.txt", "two.txt"])
        );
        let view = repo.preview();
        assert!(view["headSha"].is_null());
        repo.ask(Write::Stage, selection(&view, "first-stage", &["one.txt"]))
            .unwrap();
        let staged = repo.preview();
        assert!(
            staged["stagedPatch"]
                .as_str()
                .unwrap()
                .contains("+First commit")
        );
        repo.ask(Write::Unstage, selection(&staged, "undo", &["one.txt"]))
            .unwrap();
        let current = repo.preview();
        assert_eq!(current["staged"], json!([]));
        repo.ask(
            Write::Commit,
            json!({"action":"commit","actionId":"first","expectedBranch":"main",
            "revision":current["revision"],"filePaths":["one.txt"],"commitMessage":"Initial"}),
        )
        .unwrap();
        assert_eq!(git(&repo.root, &["rev-list", "--count", "HEAD"]), "1\n");
        assert_eq!(git(&repo.root, &["status", "--porcelain"]), "?? two.txt\n");
        fs::rename(
            repo.root.join(".git/index"),
            repo.root.join(".git/index.backup"),
        )
        .unwrap();
        assert_eq!(repo.ask(Write::Preview, json!({})), Err(Fault::Unsupported));
    }

    #[test]
    fn selected_commit_needs_a_recent_status_and_preserves_unrelated_staging() {
        let repo = Repo::new();
        git(&repo.root, &["add", "--", "two.txt"]);
        fs::write(repo.root.join("two.txt"), "later\n").unwrap();
        let request = json!({"actionId":"save","action":"commit","expectedBranch":"main",
            "filePaths":["one.txt"],"commitMessage":"Update one\n\nDetails"});
        let read = || {
            block_on(query(
                &repo.shared,
                Method::Status,
                json!({"cwd":repo.root}),
            ))
            .unwrap()
        };
        assert_eq!(repo.ask(Write::Commit, request.clone()), Err(Fault::Stale));
        let old = read();
        fs::write(repo.root.join("one.txt"), "other\n").unwrap();
        assert_eq!(repo.ask(Write::Commit, request.clone()), Err(Fault::Stale));
        let fresh = read();
        assert_ne!(
            old["workingTree"]["filesDigest"],
            fresh["workingTree"]["filesDigest"]
        );
        let mut superseded = request.clone();
        superseded["revision"] = old["workingTree"]["filesDigest"].clone();
        assert_eq!(repo.ask(Write::Commit, superseded), Err(Fault::Stale));
        let result = repo.ask(Write::Commit, request.clone()).unwrap();
        assert_eq!(result[0]["kind"], "action_started");
        assert_eq!(result[1]["kind"], "action_finished");
        assert_eq!(result[1]["result"]["commit"]["status"], "created");
        assert_eq!(result[1]["result"]["commit"]["subject"], "Update one");
        assert_eq!(
            result[1]["result"]["commit"]["commitSha"],
            git(&repo.root, &["rev-parse", "HEAD"]).trim()
        );
        assert_eq!(repo.ask(Write::Commit, request.clone()), Ok(result));
        let mut changed = request;
        changed["commitMessage"] = json!("Different");
        assert_eq!(repo.ask(Write::Commit, changed), Err(Fault::Invalid));
        assert_eq!(git(&repo.root, &["rev-list", "--count", "HEAD"]), "2\n");
        assert_eq!(git(&repo.root, &["show", "HEAD:one.txt"]), "other\n");
        assert_eq!(git(&repo.root, &["show", "HEAD:two.txt"]), "untouched\n");
        assert_eq!(git(&repo.root, &["show", ":two.txt"]), "second\n");
        assert_eq!(git(&repo.root, &["status", "--porcelain"]), "MM two.txt\n");
        assert_eq!(
            fs::read_to_string(repo.root.join("two.txt")).unwrap(),
            "later\n"
        );
    }

    #[test]
    fn stage_and_unstage_change_only_the_chosen_index_entries_and_reject_stale_reviews() {
        let repo = Repo::new();
        fs::write(repo.root.join("-new.txt"), "file\n").unwrap();
        let before = repo.preview();
        let stage = selection(&before, "stage-1", &["one.txt", "-new.txt"]);
        assert_eq!(
            repo.ask(Write::Stage, selection(&before, "bad", &["../outside"])),
            Err(Fault::Invalid)
        );
        let result = repo.ask(Write::Stage, stage.clone()).unwrap();
        assert_eq!(repo.ask(Write::Stage, stage), Ok(result));
        let staged = repo.preview();
        assert_eq!(staged["staged"], json!(["-new.txt", "one.txt"]));
        assert_eq!(staged["unstaged"], json!(["two.txt"]));
        assert_eq!(
            repo.ask(Write::Unstage, selection(&before, "old", &["one.txt"])),
            Err(Fault::Stale)
        );
        let undo = selection(&staged, "undo-1", &["one.txt"]);
        repo.ask(Write::Unstage, undo).unwrap();
        let undone = repo.preview();
        assert_eq!(undone["staged"], json!(["-new.txt"]));
        assert_eq!(
            fs::read_to_string(repo.root.join("one.txt")).unwrap(),
            "first\n"
        );
        let old = selection(&undone, "stage-2", &["two.txt"]);
        fs::write(repo.root.join("two.txt"), "edited\n").unwrap();
        assert_eq!(repo.ask(Write::Stage, old), Err(Fault::Stale));
    }

    #[test]
    fn explicit_git_grant_and_exact_checkout_are_required_even_to_preview_a_commit() {
        let mut repo = Repo::new();
        git(&repo.root, &["add", "--", "one.txt"]);
        fs::write(repo.root.join("one.txt"), "never staged\n").unwrap();
        repo.shared.access = Access {
            files: true,
            edit_files: true,
            operate: true,
            ..Default::default()
        };
        assert_eq!(repo.ask(Write::Preview, json!({})), Err(Fault::Denied));
        repo.shared.access = Access {
            git_write: true,
            ..Default::default()
        };
        assert_eq!(
            repo.ask(Write::Preview, json!({"cwd":repo.root.join("sub")})),
            Err(Fault::Denied)
        );
        assert_eq!(
            repo.ask(Write::Preview, json!({"projectId":"foreign"})),
            Err(Fault::Denied)
        );
        assert_eq!(
            repo.ask(Write::Preview, json!({"threadId":"foreign"})),
            Err(Fault::Denied)
        );
        let preview = repo.preview();
        assert_eq!(preview["branch"], "main");
        assert_eq!(preview["staged"], json!(["one.txt"]));
        assert_eq!(preview["unstaged"], json!(["one.txt", "two.txt"]));
        assert!(preview["stagedPatch"].as_str().unwrap().contains("+first"));
        assert!(
            !preview["stagedPatch"]
                .as_str()
                .unwrap()
                .contains("never staged")
        );
        assert!(preview["revision"].as_str().is_some());
        assert!(preview.get("workingPatch").is_none());
        repo.shared.access.files = true;
        fs::write(repo.root.join("untracked.txt"), "untracked secret\n").unwrap();
        let both = repo.preview();
        let working = both["workingPatch"].as_str().unwrap();
        assert!(working.contains("+never staged"));
        assert!(!working.contains("untracked secret"));
        assert_eq!(both["stagedPatch"], preview["stagedPatch"]);
    }

    #[test]
    fn staged_commit_requires_the_patch_on_this_connection_and_leaves_working_bytes_alone() {
        let repo = Repo::new();
        git(&repo.root, &["add", "--", "one.txt"]);
        fs::write(repo.root.join("one.txt"), "later\n").unwrap();
        let status = block_on(query(
            &repo.shared,
            Method::Status,
            json!({"cwd":repo.root}),
        ))
        .unwrap();
        let request = json!({"cwd":repo.root,"actionId":"staged","expectedBranch":"main",
            "revision":status["orbitIndex"]["revision"],"commitMessage":"Save only the index"});
        assert_eq!(
            repo.ask(Write::CommitStaged, request.clone()),
            Err(Fault::Stale)
        );
        let preview = repo.preview();
        assert_eq!(preview["revision"], request["revision"]);
        let mut other = repo.shared.clone();
        other.git = repo.shared.git.fork();
        assert_eq!(
            block_on(write(&other, Write::CommitStaged, request.clone())),
            Err(Fault::Stale)
        );
        let lock = repo.root.join(".git/index.lock");
        fs::write(&lock, "someone else's lock").unwrap();
        assert_eq!(
            repo.ask(Write::CommitStaged, request.clone()),
            Err(Fault::Busy)
        );
        assert_eq!(fs::read_to_string(&lock).unwrap(), "someone else's lock");
        fs::remove_file(&lock).unwrap();
        let response = repo.ask(Write::CommitStaged, request.clone()).unwrap();
        assert_eq!(response[0]["status"], "created");
        assert_eq!(
            block_on(write(&other, Write::CommitStaged, request)),
            Ok(response)
        );
        assert_eq!(git(&repo.root, &["show", "HEAD:one.txt"]), "first\n");
        assert_eq!(
            fs::read_to_string(repo.root.join("one.txt")).unwrap(),
            "later\n"
        );
        assert_eq!(git(&repo.root, &["diff", "--cached", "--name-only"]), "");
        assert_eq!(git(&repo.root, &["rev-list", "--count", "HEAD"]), "2\n");
        assert!(!lock.exists());
    }

    #[test]
    fn signing_is_never_bypassed_and_repository_hooks_do_not_run() {
        let repo = Repo::new();
        git(&repo.root, &["config", "commit.gpgSign", "true"]);
        git(&repo.root, &["config", "gpg.program", "false"]);
        let before = fs::read(repo.root.join(".git/index")).unwrap();
        let request = json!({"actionId":"signed","action":"commit","expectedBranch":"main",
            "filePaths":["one.txt"],"commitMessage":"Sign me"});
        repo.preview();
        assert_eq!(
            repo.ask(Write::Commit, request.clone()),
            Err(Fault::Unsupported)
        );
        assert_eq!(fs::read(repo.root.join(".git/index")).unwrap(), before);
        assert!(!repo.root.join(".git/index.lock").exists());
        git(&repo.root, &["config", "commit.gpgSign", "false"]);
        git(
            &repo.root,
            &["config", "hook.fixture.command", "touch hook-ran"],
        );
        git(
            &repo.root,
            &["config", "hook.fixture.event", "reference-transaction"],
        );
        repo.preview();
        repo.ask(Write::Commit, request).unwrap();
        assert!(!repo.root.join("hook-ran").exists());
        assert_eq!(
            git(&repo.root, &["log", "-1", "--format=%an <%ae>"]),
            "Example Author <author@example.invalid>\n"
        );
    }
}
