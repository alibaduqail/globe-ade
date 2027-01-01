use super::{Start, Stop, Target, Unusable, Worktree, comparison_pin, discover, recreate, text};
use crate::git::{Merged, Workspace, changes, has_commit};
use crate::runtime::repositories::actions::HandoffSetup;
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    thread,
};
use tempfile::{TempDir, tempdir};

fn git(dir: &Path, args: &[&str]) -> String {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    text(dir, &args).expect("git fixture command")
}

fn create(project: &Path, root: &Path, name: &str, base: Option<&str>) -> Result<Worktree, String> {
    super::create(project, root, name, base, &Stop::default())
}

fn validate(target: &Target) -> Result<PathBuf, Unusable> {
    super::validate(target).map(|place| place.cwd)
}

/// Merges what Changes shows now.
fn merge(target: &Target) -> Result<Option<Merged>, String> {
    super::merge(target, &changes(target)?, None, &Stop::default())
}

fn commit(root: &Path, path: &str, contents: &str) {
    fs::write(root.join(path), contents).expect("write file");
    git(root, &["add", "--", path]);
    git(root, &["commit", "-m", contents]);
}

fn project(temp: &TempDir) -> PathBuf {
    let root = temp
        .path()
        .canonicalize()
        .expect("temp folder")
        .join("original project");
    fs::create_dir_all(root.join("src")).expect("folder");
    git(&root, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.email", "test@example.invalid"),
        ("user.name", "Globe"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(&root, &["config", key, value]);
    }
    commit(&root, "src/file", "initial");
    root
}

fn start(project: &Path, name: &str) -> Target {
    let root = project.with_file_name("threads").join(name);
    let tree = create(project, &root, name, None).expect("worktree");
    Target {
        project: project.to_owned(),
        root,
        tree,
    }
}

#[test]
fn worktree_setup_uses_only_matching_personal_approvals_and_rechecks_before_launch() {
    use crate::runtime::repositories::actions::{Approval, Script, setup};
    use serde_json::json;
    let temp = tempdir().unwrap();
    let root = project(&temp);
    let target = start(&root, "topic");
    let store = root.with_file_name("settings");
    fs::create_dir(&store).unwrap();
    let script: Script = serde_json::from_value(json!({
        "name": "Build",
        "command": "printf '%s' \"$T3_PROJECT_ROOT $T3_WORKTREE_BRANCH $VALUE\" > done",
        "runOnWorktreeCreate": true, "async": false
    }))
    .unwrap();
    let approval = Approval::new(&root, &script).unwrap();
    let mut config = json!({"projects":[{"root":root,"profile":{"environment":{
        "variables":"VALUE=ok\nT3_PROJECT_ROOT=wrong",
        "actions":[script], "automatic":[approval]
    }}}]});
    let stop = Stop::default();
    let ran = target.root.join("done");
    fs::write(root.join("t3.json"), config.to_string()).unwrap();
    setup(&store, &target, &stop).unwrap();
    assert!(!ran.exists());
    let profile = store.join("spaces.json");
    fs::write(&profile, config.to_string()).unwrap();
    globe_testing::make_private(&profile);
    let cancelled = Stop::default();
    cancelled.now();
    assert!(setup(&store, &target, &cancelled).is_err());
    assert!(!ran.exists());
    setup(&store, &target, &stop).unwrap();
    assert_eq!(
        fs::read_to_string(ran).unwrap(),
        format!("{} topic ok", root.display())
    );
    assert!(!root.join("done").exists());
    config["projects"][0]["profile"]["environment"]["actions"][0]["command"] =
        json!("touch different");
    fs::write(&profile, config.to_string()).unwrap();
    assert!(approval.prepare(&store, &target).is_err());
    setup(&store, &target, &stop).unwrap();
    assert!(!target.root.join("different").exists());

    let mut revocable = script;
    revocable.command = "printf '{}' > \"$PROFILE\"; sleep 3".into();
    let grant = Approval::new(&root, &revocable).unwrap();
    config["projects"][0]["profile"]["environment"] = json!({
        "variables":format!("PROFILE={}", profile.display()),
        "actions":[revocable], "automatic":[grant]
    });
    fs::write(&profile, config.to_string()).unwrap();
    assert!(
        setup(&store, &target, &stop)
            .unwrap_err()
            .contains("revoked")
    );
}

#[test]
fn worktree_setup_accepts_a_profile_alias_but_rejects_links_inside_the_profile() {
    use crate::runtime::repositories::actions::{Approval, Script, setup};
    use serde_json::json;
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let data = project.with_file_name("data");
    let alias = project.with_file_name("alias");
    fs::create_dir(&data).unwrap();
    symlink(&data, &alias).unwrap();
    let store = alias.join("profile");
    let root = store.join("worktrees/topic");
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    let tree = create(&project, &root, "topic", None).unwrap();
    let mut target = Target {
        project,
        root,
        tree,
    };
    let script: Script = serde_json::from_value(json!({
        "name":"Build","command":"touch ready","runOnWorktreeCreate":true,"async":false
    }))
    .unwrap();
    let approval = Approval::new(&target.project, &script).unwrap();
    let config = json!({"projects":[{"root":target.project,"profile":{"environment":{
        "actions":[script],"automatic":[approval]
    }}}]});
    let profile = store.join("spaces.json");
    fs::write(&profile, config.to_string()).unwrap();
    globe_testing::make_private(profile);
    setup(&store, &target, &Stop::default()).unwrap();
    let ran = target.root.join("ready");
    assert!(ran.exists());
    fs::remove_file(&ran).unwrap();
    symlink(store.join("worktrees"), store.join("redirect")).unwrap();
    target.root = store.join("redirect/topic");
    assert!(setup(&store, &target, &Stop::default()).is_err());
    assert!(!ran.exists());
}

#[test]
fn handoff_setup_keeps_review_order_and_runs_only_blocking_actions() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let target = start(&project, "topic");
    let store = project.with_file_name("settings");
    save_handoff_setup(
        &store,
        &project,
        &[
            ("Watch", "touch unexpected", true),
            ("Install", "printf a >> progress", false),
            ("Serve", "touch unexpected", true),
            ("Build", "printf b >> progress", false),
        ],
        "VALUE=private",
    );
    let plan = HandoffSetup::read(&store, &project).unwrap();
    assert_eq!(
        plan.scripts().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["Watch", "Install", "Serve", "Build"]
    );
    plan.run(&store, &target, &Stop::default(), || Ok(()))
        .unwrap();
    assert_eq!(fs::read(target.root.join("progress")).unwrap(), b"ab");
    assert!(!target.root.join("unexpected").exists());
    assert_eq!(
        plan.background()
            .map(|a| a.script().name.as_str())
            .collect::<Vec<_>>(),
        ["Watch", "Serve"]
    );
}

fn save_handoff_setup(
    store: &Path,
    project: &Path,
    scripts: &[(&str, &str, bool)],
    variables: &str,
) {
    use crate::runtime::repositories::actions::{Approval, Script};
    use serde_json::json;
    let actions: Vec<Script> = scripts
        .iter()
        .map(|(name, command, background)| {
            serde_json::from_value(json!({
                "name":name, "command":command, "runOnWorktreeCreate":true, "async":background
            }))
            .unwrap()
        })
        .collect();
    let automatic: Vec<_> = actions
        .iter()
        .rev()
        .map(|script| Approval::new(project, script).unwrap())
        .collect();
    let config = json!({"projects":[{"root":project,"profile":{"environment":{
        "actions":actions,"automatic":automatic,"variables":variables
    }}}]});
    fs::create_dir_all(store).unwrap();
    let profile = store.join("spaces.json");
    fs::write(&profile, config.to_string()).unwrap();
    globe_testing::make_private(profile);
}

#[test]
fn handoff_setup_allows_background_only_without_launching_on_the_host() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let target = start(&project, "topic");
    let store = project.with_file_name("settings");
    let scripts = [("Watch", "touch unexpected", true)];
    save_handoff_setup(&store, &project, &scripts, "VALUE=private");
    let plan = HandoffSetup::read(&store, &project).unwrap();
    plan.run(&store, &target, &Stop::default(), || {
        panic!("unexpected host launch")
    })
    .unwrap();
    let desktop = HandoffSetup::read(&store, &project).unwrap();
    let stamp = desktop.stamp();
    assert_eq!(stamp, plan.stamp());
    assert_eq!(stamp.len(), 64);
    assert!(stamp.bytes().all(|b| b.is_ascii_hexdigit()));
    let watch = desktop.background().next().unwrap();
    let prepared = desktop.prepare_background(&store, &target, watch).unwrap();
    assert_eq!(prepared.folder.path(), target.root);
    assert!(
        prepared
            .variables
            .contains(&("VALUE".into(), "private".into()))
    );
    assert!(!target.root.join("unexpected").exists());
}

#[test]
fn handoff_setup_rejects_a_changed_plan_or_environment_while_queued() {
    use crate::runtime::repositories::actions::Approval;
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let target = start(&project, "topic");
    let store = project.with_file_name("settings");
    let install = ("Install", "touch installed", false);
    let watch = ("Watch", "touch unexpected", true);
    let scripts = [install, watch];
    let saved = |scripts: &[(&str, &str, bool)], variables: &str| {
        save_handoff_setup(&store, &project, scripts, variables);
        HandoffSetup::read(&store, &project).unwrap()
    };
    let plan = saved(&scripts, "VALUE=private");
    let queued = plan.background().next().unwrap();
    let prepare = || plan.prepare_background(&store, &target, queued);
    let blocking = Approval::new(&project, plan.scripts().next().unwrap()).unwrap();
    assert!(plan.prepare_background(&store, &target, &blocking).is_err());
    assert!(prepare().is_ok());
    for (changed, variables) in [
        ([watch, install], "VALUE=private"),
        (
            [("Install", "touch changed", false), watch],
            "VALUE=private",
        ),
        (scripts, "VALUE=changed"),
    ] {
        let other = saved(&changed, variables);
        assert_ne!(plan.stamp(), other.stamp());
        assert!(prepare().is_err());
    }
    saved(&scripts, "VALUE=private");
    assert!(prepare().is_ok());
    let profile = store.join("spaces.json");
    let mut config: serde_json::Value =
        serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
    config["projects"][0]["profile"]["environment"]["automatic"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    fs::write(profile, config.to_string()).unwrap();
    assert!(prepare().is_err());
}

#[test]
fn handoff_setup_rejects_a_replaced_worktree_or_a_changed_branch_or_commit() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let target = start(&project, "topic");
    let store = project.with_file_name("settings");
    save_handoff_setup(&store, &project, &[("Watch", "touch unexpected", true)], "");
    let plan = HandoffSetup::read(&store, &project).unwrap();
    plan.pin_checkout(&target).unwrap();
    let queued = plan.background().next().unwrap();
    let prepare = || plan.prepare_background(&store, &target, queued);
    let root = &target.root;
    let old = root.with_file_name("old");
    fs::rename(root, &old).unwrap();
    fs::create_dir(root).unwrap();
    fs::copy(old.join(".git"), root.join(".git")).unwrap();
    assert!(prepare().is_err());
    fs::remove_file(root.join(".git")).unwrap();
    fs::remove_dir(root).unwrap();
    fs::rename(&old, root).unwrap();
    assert!(prepare().is_ok());
    git(root, &["switch", "-c", "another"]);
    assert!(prepare().is_err());
    git(root, &["switch", "topic"]);
    commit(root, "src/file", "new commit");
    assert!(prepare().is_err());
}

#[test]
fn nested_worktrees_use_the_reviewed_local_base_without_overwriting_anything() {
    use crate::git::NestedWorktree;
    let temp = tempdir().unwrap();
    let root = project(&temp);
    let child = root.join("packages/api");
    fs::create_dir_all(&child).unwrap();
    git(&child, &["init", "-b", "main"]);
    git(&child, &["config", "user.name", "Globe"]);
    git(&child, &["config", "user.email", "test@example.invalid"]);
    git(&child, &["config", "commit.gpgsign", "false"]);
    commit(&child, ".gitattributes", "service filter=project\n");
    commit(&child, "service", "base");
    git(&child, &["switch", "-c", "mine"]);
    commit(&child, "service", "mine");
    fs::write(child.join("service"), "local edits").unwrap();
    git(
        &child,
        &["config", "filter.project.smudge", "touch ran; cat"],
    );
    let parent = start(&root, "topic");
    let nested = parent.root.join("packages/api");
    let plan = NestedWorktree::plan(&parent, &child).unwrap();
    assert_eq!(plan.target().tree.base.as_deref(), Some("main"));
    let cancelled = Stop::default();
    cancelled.now();
    assert!(plan.create(&cancelled).is_err());
    assert!(!nested.exists());
    plan.create(&Stop::default()).unwrap();
    let found = NestedWorktree::open(&parent, &nested).unwrap();
    assert!(
        matches!(found, Workspace::Repository(_)),
        "nested reviews must stay scoped to their repository"
    );
    assert_eq!(found.check().unwrap().branch(), Some("topic"));
    assert!(!nested.join("ran").exists());
    assert!(!child.join("ran").exists());
    assert_eq!(fs::read_to_string(nested.join("service")).unwrap(), "base");
    fs::write(nested.join("service"), "new edits").unwrap();
    assert!(plan.create(&Stop::default()).is_err());
    assert_eq!(
        fs::read_to_string(nested.join("service")).unwrap(),
        "new edits"
    );
    assert_eq!(
        fs::read_to_string(child.join("service")).unwrap(),
        "local edits"
    );
    let other = start(&root, "second");
    let other_plan = NestedWorktree::plan(&other, &child).unwrap();
    let outside = root.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, other.root.join("packages")).unwrap();
    assert!(other_plan.create(&Stop::default()).is_err());
    assert!(!outside.join("api").exists());
    assert!(NestedWorktree::open(&other, &nested).is_err());
    assert!(NestedWorktree::plan(&parent, &root).is_err());

    let third = start(&root, "third");
    let reviewed = NestedWorktree::plan(&third, &child).unwrap();
    let packages = third.root.join("packages");
    fs::create_dir(&packages).unwrap();
    git(&packages, &["init", "--template=", "-b", "main"]);
    assert!(reviewed.create(&Stop::default()).is_err());
    assert!(!packages.join("api").exists());
    assert!(git(&child, &["branch", "--list", "third"]).is_empty());
}

#[test]
fn independent_worktree_requires_its_saved_attachment_and_preserves_the_source() {
    use crate::git::NestedWorktree;

    let temp = tempdir().unwrap();
    let main = project(&temp);
    let folder = main.join("src");
    let root = main.with_file_name("thread");
    let parent = Target {
        tree: create(&folder, &root, "topic", None).unwrap(),
        project: folder,
        root,
    };
    let other = tempdir().unwrap();
    let source = project(&other);
    fs::write(source.join("src/file"), "unpublished").unwrap();
    let old = serde_json::to_string(&parent.tree).unwrap();
    assert!(!old.contains("companions"));
    assert_eq!(serde_json::from_str::<Worktree>(&old).unwrap(), parent.tree);

    let plan = NestedWorktree::plan_independent(&parent, &source).unwrap();
    let path = parent.root.join("src/repos/original project");
    assert_eq!(plan.target().root, path);
    assert_eq!(plan.target().tree.branch, "topic");
    let stop = Stop::default();
    assert!(plan.create(&stop).is_err());
    let cancelled = Stop::default();
    cancelled.now();
    assert!(plan.create_independent(&cancelled).is_err());
    assert!(!path.exists());
    let pin = plan.create_independent(&stop).unwrap();
    assert_eq!(pin.project(), source);
    assert_eq!(pin.relative(), Path::new("repos/original project"));
    assert!(NestedWorktree::open(&parent, &path).is_err());
    assert!(start(&main, "other").with_companion(pin.clone()).is_err());
    let mut attached = parent.with_companion(pin.clone()).unwrap();
    assert!(attached.with_companion(pin).is_err());
    let saved = serde_json::to_vec(&attached.tree).unwrap();
    attached.tree = serde_json::from_slice(&saved).unwrap();
    assert!(NestedWorktree::plan_independent(&attached, &source).is_err());
    let scope = NestedWorktree::open(&attached, &path).unwrap();
    assert_eq!(scope.check().unwrap().branch(), Some("topic"));
    assert_eq!(
        fs::read_to_string(path.join("src/file")).unwrap(),
        "initial"
    );
    assert_eq!(
        fs::read_to_string(source.join("src/file")).unwrap(),
        "unpublished"
    );
    assert_eq!(git(&source, &["branch", "--show-current"]), "main");
}

#[test]
fn independent_worktree_rechecks_both_repositories_and_destination_before_creation() {
    use crate::git::NestedWorktree;

    let temp = tempdir().unwrap();
    let parent = start(&project(&temp), "topic");
    let other = tempdir().unwrap();
    let source = project(&other);
    let plan = || NestedWorktree::plan_independent(&parent, &source);
    let reviewed = plan().unwrap();
    let stop = Stop::default();
    commit(&source, "src/file", "source moved");
    assert!(reviewed.create_independent(&stop).is_err());
    let reviewed = plan().unwrap();
    commit(&parent.root, "src/file", "thread moved");
    assert!(reviewed.create_independent(&stop).is_err());
    let reviewed = plan().unwrap();
    let repos = parent.root.join("repos");
    let outside = source.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, &repos).unwrap();
    assert!(reviewed.create_independent(&stop).is_err());
    assert!(!outside.join("original project").exists());
    fs::remove_file(&repos).unwrap();
    let path = &reviewed.target().root;
    fs::create_dir_all(path).unwrap();
    assert!(plan().is_err());
    commit(&parent.root, "repos/original project/file", "tracked");
    git(&parent.root, &["rm", "-r", "repos"]);
    assert!(plan().is_err());
    assert!(git(&source, &["branch", "--list", "topic"]).is_empty());
}

#[test]
fn independent_worktree_rejects_nested_linked_and_unsafe_sources() {
    use crate::git::NestedWorktree;

    let temp = tempdir().unwrap();
    let parent = start(&project(&temp), "topic");
    let other = tempdir().unwrap();
    let source = project(&other);
    let linked = start(&source, "linked");
    let alias = source.with_file_name("alias");
    symlink(&source, &alias).unwrap();
    for path in [&parent.project, &parent.root, &linked.root, &alias] {
        assert!(NestedWorktree::plan_independent(&parent, path).is_err());
    }
    let nested = parent.project.join("tools");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    git(
        &nested,
        &[
            "-c",
            "user.name=Globe",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "nested",
        ],
    );
    let ordinary = NestedWorktree::plan(&parent, &nested).unwrap();
    assert!(ordinary.create_independent(&Stop::default()).is_err());
    assert!(NestedWorktree::plan_independent(&parent, &nested).is_err());
    for name in [".hidden", "-flag", "trailing ", "unsafe\nname", "path*"] {
        let path = source.with_file_name(name);
        fs::rename(&source, &path).unwrap();
        assert!(NestedWorktree::plan_independent(&parent, &path).is_err());
        fs::rename(&path, &source).unwrap();
    }
}

#[test]
fn independent_worktree_rejects_replaced_source_checkout_and_registration_after_restart() {
    use crate::git::NestedWorktree;

    let temp = tempdir().unwrap();
    let parent = start(&project(&temp), "topic");
    let other = tempdir().unwrap();
    let source = project(&other);
    let plan = NestedWorktree::plan_independent(&parent, &source).unwrap();
    let root = &plan.target().root;
    let pin = plan.create_independent(&Stop::default()).unwrap();
    let parent = parent.with_companion(pin).unwrap();
    let scope = NestedWorktree::open(&parent, root).unwrap();
    let admin = PathBuf::from(git(root, &["rev-parse", "--absolute-git-dir"]));
    let rejected = || {
        assert!(NestedWorktree::open(&parent, root).is_err());
        assert!(scope.check().is_err());
    };
    let marker = root.join(".git");
    let saved = fs::read(&marker).unwrap();
    fs::write(
        &marker,
        format!("gitdir: {}\n", parent.project.join(".git").display()),
    )
    .unwrap();
    rejected();
    fs::write(&marker, saved).unwrap();
    let backlink = admin.join("gitdir");
    let saved = fs::read(&backlink).unwrap();
    fs::write(&backlink, "elsewhere\n").unwrap();
    rejected();
    fs::write(&backlink, saved).unwrap();
    for path in [&source, &source.join(".git"), root, &admin] {
        // Preserve all Git files and paths. Only the enclosing directory changes.
        let original = path.with_file_name("saved-folder");
        fs::rename(path, &original).unwrap();
        fs::create_dir(path).unwrap();
        let move_entries = |from: &Path, to: &Path| {
            for entry in fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                fs::rename(entry.path(), to.join(entry.file_name())).unwrap();
            }
        };
        move_entries(&original, path);
        rejected();
        move_entries(path, &original);
        fs::remove_dir(path).unwrap();
        fs::rename(&original, path).unwrap();
        assert!(scope.check().is_ok());
    }
}

#[test]
fn listing_repositories_does_not_launch_a_clean_filter() {
    let temp = tempdir().unwrap();
    let root = project(&temp);
    fs::write(root.join(".gitattributes"), "src/file filter=project\n").unwrap();
    git(&root, &["config", "filter.project.clean", "touch ran; cat"]);
    fs::write(root.join("src/file"), "updated").unwrap();
    fs::File::open(root.join("src/file"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let workspace = Workspace::repository(&root).unwrap();
    let repo = crate::git::RepositoryStatus::read(&workspace).unwrap();
    assert_eq!(repo.modified, 1);
    assert_eq!(repo.untracked, 1);
    assert!(
        !root.join("ran").exists(),
        "a scan ran the project's filter"
    );
    let review = changes(&workspace).unwrap();
    let file = review
        .files
        .iter()
        .find(|f| f.path == Path::new("src/file"))
        .unwrap();
    let patch = crate::git::diff(&workspace, file).unwrap().patch.unwrap();
    assert!(patch.contains("+updated"));
    assert!(
        !root.join("ran").exists(),
        "opening a review ran a project filter"
    );
}

#[test]
fn a_submodule_is_reviewed_separately_and_its_parent_only_shows_the_pin() {
    use crate::git::RepositoryStatus;
    let source_dir = tempdir().unwrap();
    let source = project(&source_dir);
    let dir = tempdir().unwrap();
    let parent = project(&dir);
    git(
        &parent,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--",
            source.to_str().unwrap(),
            "lib",
        ],
    );
    git(&parent, &["commit", "-m", "pin module"]);
    let child = parent.join("lib");
    let thread = start(&parent, "topic");
    assert!(crate::git::NestedWorktree::plan_independent(&thread, &child).is_err());
    let nested = crate::git::NestedWorktree::plan(&thread, &child).unwrap();
    nested.create(&Stop::default()).unwrap();
    assert_eq!(
        git(&thread.root.join("lib"), &["branch", "--show-current"]),
        "topic"
    );
    let scope = Workspace::repository(&child).unwrap();
    let owner = Workspace::repository(&parent).unwrap();
    fs::write(child.join("src/file"), "edited").unwrap();
    assert_eq!(RepositoryStatus::read(&scope).unwrap().modified, 1);
    assert_eq!(RepositoryStatus::read(&owner).unwrap().modified, 0);
    assert!(changes(&owner).unwrap().files.is_empty());
    assert_eq!(
        changes(&scope).unwrap().files[0].path,
        Path::new("src/file")
    );
    git(&child, &["add", "src/file"]);
    git(
        &child,
        &[
            "-c",
            "user.name=Globe",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "--no-gpg-sign",
            "-m",
            "change module",
        ],
    );
    assert_eq!(changes(&owner).unwrap().files[0].path, Path::new("lib"));
    let redirect = parent.join("fake");
    fs::create_dir(&redirect).unwrap();
    fs::copy(child.join(".git"), redirect.join(".git")).unwrap();
    assert!(Workspace::repository(&redirect).is_err());

    // A directory can contain submodules without being one itself.
    let impostor = parent.join("folder");
    git(
        &parent,
        &[
            "init",
            "--template=",
            "--separate-git-dir",
            parent.join(".git/modules/other").to_str().unwrap(),
            "folder",
        ],
    );
    let pin = git(&parent, &["rev-parse", "HEAD"]);
    git(
        &parent,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{pin},folder/nested"),
        ],
    );
    assert!(Workspace::repository(&impostor).is_err());
}

#[test]
fn switching_a_selected_branch_checks_the_reviewed_head_and_checkout() {
    use crate::git::RepositoryStatus;
    let temp = tempdir().unwrap();
    let root = project(&temp);
    let copy = start(&root, "issue");
    let scope = Workspace::repository(&root).unwrap();
    let status = RepositoryStatus::read(&scope).unwrap();
    for name in ["-f", "HEAD", "@{-1}", "a..b", "ab:cd", "ab cd"] {
        assert!(status.switch_branch(name, true).is_err(), "{name}");
    }
    fs::write(root.join("src/file"), "pending edit").unwrap();
    status.switch_branch("my/work", true).unwrap();
    assert_eq!(git(&root, &["branch", "--show-current"]), "my/work");
    assert_eq!(
        fs::read_to_string(root.join("src/file")).unwrap(),
        "pending edit"
    );
    assert!(status.switch_branch("stale", true).is_err());
    let before_commit = RepositoryStatus::read(&scope).unwrap();
    assert!(before_commit.switch_branch("main", false).is_err());
    commit(&root, "src/file", "new commit");
    assert!(before_commit.switch_branch("main", false).is_err());
    let latest = RepositoryStatus::read(&scope).unwrap();
    assert!(
        latest
            .local_branches()
            .unwrap()
            .iter()
            .any(|branch| branch == "main")
    );
    latest.switch_branch("main", false).unwrap();
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert_eq!(
        git(&copy.root, &["branch", "--show-current"]),
        copy.tree.branch
    );
    assert_eq!(
        fs::read_to_string(root.join("src/file")).unwrap(),
        "initial"
    );
    git(&root, &["switch", "--detach"]);
    let detached = RepositoryStatus::read(&scope).unwrap();
    assert!(detached.switch_branch("main", false).is_err());
    detached.switch_branch("save-detached", true).unwrap();
    assert_eq!(git(&root, &["branch", "--show-current"]), "save-detached");
}

#[test]
fn commit_is_limited_to_the_staged_files_of_the_selected_branch() {
    let temp = tempdir().unwrap();
    let root = project(&temp);
    let scope = Workspace::repository(&root).unwrap();
    fs::write(root.join("new"), "review me").unwrap();
    let before = changes(&scope).unwrap();
    crate::git::stage(&scope, &before.files).unwrap();
    let staged = changes(&scope).unwrap();
    let stop = Stop::default();
    git(&root, &["switch", "-c", "other"]);
    assert!(crate::git::commit(&scope, "selected", &staged, &stop).is_err());
    git(&root, &["switch", "main"]);
    let implicit = Workspace::Project(root.clone());
    assert!(crate::git::commit(&scope, "selected", &changes(&implicit).unwrap(), &stop).is_err());
    crate::git::commit(&scope, "selected", &staged, &stop).unwrap();
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s", "main"]),
        "selected"
    );
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s", "other"]),
        "initial"
    );
}

#[test]
fn selected_repository_never_falls_back_to_its_parent_or_a_replacement() {
    let temp = tempdir().unwrap();
    let parent = project(&temp);
    let child = parent.join("api");
    fs::create_dir(&child).unwrap();
    git(&child, &["init", "-b", "feature"]);
    fs::write(child.join("request"), "new").unwrap();
    let scope = Workspace::repository(&child).unwrap();
    assert_eq!(scope.check().unwrap().into_path(), child);
    let listing = changes(&scope).unwrap();
    assert_eq!(listing.branch.as_deref(), Some("feature"));
    assert_eq!(listing.files.len(), 1);
    assert_eq!(listing.files[0].path, Path::new("request"));
    fs::rename(child.join(".git"), temp.path().join("saved")).unwrap();
    assert!(changes(&scope).is_err(), "the parent must not be reviewed");
    assert!(scope.check().is_err(), "a command must not start here");
    git(&child, &["init", "-b", "feature"]);
    assert!(crate::git::stage(&scope, &listing.files).is_err());
    assert!(git(&child, &["ls-files"]).is_empty());
    fs::rename(&child, parent.join("moved")).unwrap();
    symlink(&parent, &child).unwrap();
    assert!(scope.check().is_err());
}

#[test]
fn external_worktrees_only_offer_live_siblings_and_recheck_the_reviewed_checkout() {
    let temp = tempdir().unwrap();
    let root = project(&temp);
    let profile = root.with_file_name("Globe profile");
    let managed = profile.join("worktrees/thread");
    let other = root.with_file_name("another \"checkout\"");
    let detached = root.with_file_name("detached");
    let missing = root.with_file_name("missing");
    for (path, branch) in [
        (&managed, "mine"),
        (&other, "feature/review"),
        (&missing, "gone"),
    ] {
        git(
            &root,
            &["worktree", "add", "-b", branch, path.to_str().unwrap()],
        );
    }
    git(
        &root,
        &["worktree", "add", "--detach", detached.to_str().unwrap()],
    );
    fs::rename(&missing, root.with_file_name("moved")).unwrap();
    fs::write(other.join("src/file"), "unfinished work").unwrap();
    let before = git(&root, &["worktree", "list", "--porcelain", "-z"]);
    let list = |source: &Path| super::external::list(source, Some(&profile)).unwrap();
    let choices = list(&root);
    assert_eq!(choices.len(), 2);
    let branch = choices.iter().find(|w| w.root == other).unwrap();
    assert_eq!(branch.branch.as_deref(), Some("feature/review"));
    branch.recheck(&root).unwrap();
    let pin = choices.iter().find(|w| w.root == detached).unwrap();
    assert!(pin.branch.is_none());
    pin.recheck(&root).unwrap();
    let siblings = list(&other);
    assert_eq!(siblings.len(), 1);
    assert_eq!(siblings[0].root, detached);
    assert_eq!(
        git(&root, &["worktree", "list", "--porcelain", "-z"]),
        before
    );
    assert_eq!(
        fs::read_to_string(other.join("src/file")).unwrap(),
        "unfinished work"
    );

    git(&other, &["branch", "-m", "renamed"]);
    assert!(branch.recheck(&root).is_err());
    let relocated = root.with_file_name("previous");
    fs::rename(&other, &relocated).unwrap();
    symlink(&relocated, &other).unwrap();
    assert!(
        list(&root)
            .iter()
            .all(|w| w.root != other && w.root != relocated)
    );
    assert_eq!(
        fs::read_to_string(other.join("src/file")).unwrap(),
        "unfinished work"
    );
}

#[test]
fn discovery_distinguishes_plain_unborn_broken_and_detached() {
    let temp = tempdir().expect("temp");
    let dir = temp.path();
    assert_eq!(discover(dir).expect("plain"), None);
    fs::create_dir(dir.join(".git")).expect("malformed");
    assert!(discover(dir).is_err());
    git(dir, &["init", "-b", "main"]);
    assert!(discover(dir).is_err());
    assert!(!has_commit(dir));

    let other = tempdir().expect("temp");
    let original = project(&other);
    git(&original, &["switch", "--detach"]);
    assert!(has_commit(&original));
    git(&original, &["switch", "main"]);
    assert!(has_commit(&original));
    git(&original, &["pack-refs", "--all"]);
    assert!(has_commit(&original));
    git(&original, &["switch", "--detach"]);
    let repo = discover(&original).expect("discovery").expect("Git");
    assert_eq!(repo.branch, None);
    assert_eq!(repo.branches, ["main"]);
    let detached = start(&original, "task");
    assert_eq!(detached.tree.base, None);
    assert_eq!(detached.tree.start, repo.head);
    assert!(merge(&detached).is_err());
}

#[test]
fn threads_edit_the_same_path_without_touching_the_dirty_original() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    fs::write(original.join("src/file"), "uncommitted").expect("edit");
    let repo = discover(&original).expect("discovery").expect("Git");
    assert!(repo.dirty);
    let one = start(&original, "globe/one");
    let two = start(&original, "globe/two");
    assert_eq!(one.tree.base.as_deref(), Some("main"));
    assert_eq!(one.tree.start, repo.head);
    for (target, contents) in [(&one, "one"), (&two, "two")] {
        let file = validate(target).expect("cwd").join("src/file");
        assert_eq!(fs::read_to_string(&file).expect("read"), "initial");
        fs::write(&file, contents).expect("edit");
    }
    for (root, expected) in [
        (&original, "uncommitted"),
        (&one.root, "one"),
        (&two.root, "two"),
    ] {
        assert_eq!(
            fs::read_to_string(root.join("src/file")).expect("read"),
            expected
        );
    }
}

#[test]
fn comparison_copies_keep_the_reviewed_commit_and_subfolder_when_the_branch_moves() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let folder = original.join("src");
    let pin = comparison_pin(&folder).expect("pin");
    let copy = |name: &str| {
        let root = original.with_file_name(name);
        let tree = super::create(&folder, &root, name, Start::Pinned(&pin), &Stop::default())
            .expect("copy");
        Target {
            project: folder.clone(),
            root,
            tree,
        }
    };
    let first = copy("one");
    commit(&original, "src/file", "newer");
    fs::write(folder.join("file"), "unsaved").expect("edit");
    let second = copy("two");
    assert_ne!(pin.commit, git(&original, &["rev-parse", "HEAD"]));
    for target in [&first, &second] {
        assert_eq!(target.tree.base.as_deref(), Some("main"));
        assert_eq!(target.tree.start, pin.commit);
        assert_eq!(git(&target.root, &["rev-parse", "HEAD"]), pin.commit);
        let cwd = pin
            .check(&Workspace::from(target))
            .expect("verified")
            .into_path();
        assert_eq!(cwd, target.root.join("src"));
        assert_eq!(
            fs::read_to_string(cwd.join("file")).expect("read"),
            "initial"
        );
    }
    assert_eq!(
        fs::read_to_string(folder.join("file")).expect("original"),
        "unsaved"
    );
    assert!(pin.check(&Workspace::Project(folder)).is_err());
    fs::write(first.root.join("changed"), "edited").expect("edit");
    assert!(pin.check(&Workspace::from(&first)).is_err());
    git(&second.root, &["merge", "--ff-only", "main"]);
    assert!(pin.check(&Workspace::from(&second)).is_err());
}

#[test]
fn a_comparison_cannot_start_with_an_edit_hidden_from_git_status() {
    let temp = tempdir().unwrap();
    let original = project(&temp);
    let pin = comparison_pin(&original).unwrap();
    let target = start(&original, "attempt");
    let workspace = Workspace::from(&target);
    assert_eq!(
        pin.check(&workspace).unwrap().head(),
        Some(pin.commit.as_str())
    );
    for flag in ["assume-unchanged", "skip-worktree"] {
        git(
            &target.root,
            &["update-index", &format!("--{flag}"), "src/file"],
        );
        fs::write(target.root.join("src/file"), "not reviewed").unwrap();
        assert_eq!(git(&target.root, &["status", "--porcelain"]), "");
        assert!(pin.check(&workspace).is_err());
        fs::write(target.root.join("src/file"), "initial").unwrap();
        git(
            &target.root,
            &["update-index", &format!("--no-{flag}"), "src/file"],
        );
        pin.check(&workspace).unwrap();
    }
}

#[test]
fn comparison_refuses_a_replaced_repository_and_damaged_commit_before_creating_a_copy() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let pin = comparison_pin(&original).expect("pin");
    let root = original.with_file_name("copy");
    let attempt = |pin: &super::Pin| {
        super::create(
            &original,
            &root,
            "attempt",
            Start::Pinned(pin),
            &Stop::default(),
        )
    };
    for commit in [
        "HEAD".to_owned(),
        git(&original, &["rev-parse", "HEAD^{tree}"]),
    ] {
        assert!(
            attempt(&super::Pin {
                commit,
                ..pin.clone()
            })
            .is_err()
        );
    }
    git(&original, &["switch", "--detach"]);
    assert!(comparison_pin(&original).is_err());
    git(&original, &["switch", "main"]);
    // A second checkout at the same path can even have the same commit.
    let moved = original.with_file_name("moved");
    fs::rename(&original, &moved).expect("move");
    git(
        &moved,
        &["clone", "--local", ".", original.to_str().expect("path")],
    );
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), pin.commit);
    assert!(attempt(&pin).is_err());
    assert!(!root.exists());
}

#[test]
fn worktree_handoff_uses_the_exact_local_base_and_refuses_replacements() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("handoff");
    let start = git(&project, &["rev-parse", "HEAD"]);
    git(&project, &["branch", "base"]);
    git(&project, &["branch", "globe"]);
    commit(&project, "src/file", "later");
    let original = super::checkout_identity(&project).unwrap().unwrap();
    assert!(
        original
            .create_handoff(&project, &root, "globe/topic", None, None, None)
            .is_err()
    );
    assert!(!root.exists());
    assert!(super::tip(&project, "globe-topic").unwrap().is_none());
    git(&project, &["switch", "--detach"]);
    assert!(
        original
            .create_handoff(&project, &root, "topic", None, None, None)
            .is_err()
    );
    let detached = super::checkout_identity(&project).unwrap().unwrap();
    assert!(
        detached
            .create_handoff(&project, &root, "topic", None, None, None)
            .is_err()
    );
    let tree = detached
        .create_handoff(&project, &root, "topic", Some("base"), None, None)
        .unwrap()
        .target
        .tree;
    assert_eq!(tree.start, start);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), start);
    assert_eq!(git(&root, &["branch", "--show-current"]), "topic");
    assert_eq!(fs::read(root.join("src/file")).unwrap(), b"initial");
    assert_eq!(fs::read(project.join("src/file")).unwrap(), b"later");
    let previous = project.with_file_name("previous");
    let admin = project.join(".git");
    fs::rename(&admin, &previous).unwrap();
    fs::create_dir(&admin).unwrap();
    for entry in fs::read_dir(&previous).unwrap() {
        let entry = entry.unwrap();
        fs::rename(entry.path(), admin.join(entry.file_name())).unwrap();
    }
    assert!(
        super::checkout_identity(&project)
            .unwrap()
            .unwrap()
            .create_handoff(&project, &root, "topic", Some("base"), None, None)
            .is_err()
    );
    assert!(
        detached
            .create_handoff(
                &project,
                &project.with_file_name("swapped"),
                "other",
                Some("main"),
                None,
                None,
            )
            .is_err()
    );
    assert!(super::tip(&project, "other").unwrap().is_none());
}

#[test]
fn worktree_handoff_uses_the_reviewed_tracking_tip_and_keeps_remote_claims_distinct() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("handoff");
    let reference = "refs/remotes/upstream/release";
    git(&project, &["remote", "add", "upstream", "."]);
    let args = [
        "fetch",
        "--no-tags",
        "--no-recurse-submodules",
        "upstream",
        "main:refs/remotes/upstream/release",
    ]
    .map(OsStr::new);
    let mut fetch = crate::git::command::saved(&project, &args, None);
    fetch
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file");
    let output =
        crate::git::command::bounded(&mut fetch, "Git", std::time::Duration::from_secs(10))
            .unwrap();
    assert!(output.status.success(), "{output:?}");
    let fetched = git(&project, &["rev-parse", "HEAD"]);
    git(
        &project,
        &["branch", "--set-upstream-to=upstream/release", "main"],
    );
    commit(&project, "src/file", "only local");
    git(&project, &["branch", "upstream/release"]);
    git(&project, &["tag", "upstream/release"]);
    let original = super::checkout_identity(&project).unwrap().unwrap();
    let read = || original.remote_handoff("topic", None).unwrap();
    let reviewed = read();
    assert_eq!(reviewed.source.reference, reference);
    assert_eq!(reviewed.commit, fetched);
    let create = |remote: Option<&super::RemoteHandoff>| {
        original.create_handoff(&project, &root, "topic", None, remote, None)
    };
    git(&project, &["update-ref", reference, "HEAD"]);
    assert!(create(Some(&reviewed)).is_err());
    assert!(!root.exists());
    assert!(super::tip(&project, "topic").unwrap().is_none());
    git(&project, &["update-ref", reference, &fetched]);
    let pending = create(Some(&reviewed)).unwrap();
    assert_eq!(pending.target.tree.base.as_deref(), Some("main"));
    assert_eq!(pending.target.tree.start, fetched);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), fetched);
    assert_eq!(fs::read(root.join("src/file")).unwrap(), b"initial");
    assert_eq!(fs::read(project.join("src/file")).unwrap(), b"only local");
    assert_eq!(
        git(
            &root,
            &["for-each-ref", "--format=%(upstream)", "refs/heads/topic"]
        ),
        ""
    );
    assert_eq!(create(Some(&read())).unwrap().target, pending.target);
    git(&project, &["remote", "set-url", "upstream", "other"]);
    assert!(create(Some(&read())).is_err());
    git(&project, &["remote", "set-url", "upstream", "."]);
    git(&project, &["update-ref", reference, "HEAD"]);
    assert!(create(Some(&read())).is_err());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), fetched);
}

#[test]
fn remote_handoff_recreates_its_reviewed_commit_when_branch_and_folder_are_gone() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("handoff");
    let same_root = project.with_file_name("same-name");
    let fork_root = project.with_file_name("fork");
    let reference = "refs/remotes/upstream/release";
    git(&project, &["remote", "add", "upstream", "."]);
    let args = [
        "fetch",
        "--no-tags",
        "--no-recurse-submodules",
        "upstream",
        "main:refs/remotes/upstream/release",
    ]
    .map(OsStr::new);
    let mut fetch = crate::git::command::saved(&project, &args, None);
    fetch
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file");
    let output =
        crate::git::command::bounded(&mut fetch, "Git", std::time::Duration::from_secs(10))
            .unwrap();
    assert!(output.status.success(), "{output:?}");
    let fetched = git(&project, &["rev-parse", "HEAD"]);
    git(
        &project,
        &["branch", "--set-upstream-to=upstream/release", "main"],
    );
    commit(&project, "src/file", "only local");
    git(&project, &["branch", "upstream/release"]);
    git(
        &project,
        &["config", "branch.upstream/release.remote", "upstream"],
    );
    git(
        &project,
        &[
            "config",
            "branch.upstream/release.merge",
            "refs/heads/release",
        ],
    );
    let original = super::checkout_identity(&project).unwrap().unwrap();
    let reviewed = original.remote_handoff("topic", None).unwrap();
    assert_eq!(reviewed.source.reference, reference);
    assert_eq!(reviewed.commit, fetched);
    let mut target = original
        .create_handoff(&project, &root, "topic", None, Some(&reviewed), None)
        .unwrap()
        .target;
    assert_eq!(target.tree.base.as_deref(), Some("main"));
    assert_eq!(target.tree.start, fetched);
    assert!(target.tree.from_remote);
    assert_eq!(
        serde_json::to_value(&target.tree)
            .unwrap()
            .get("from_remote"),
        Some(&serde_json::json!(true))
    );
    let same_reviewed = original
        .remote_handoff("same-name", Some("upstream/release"))
        .unwrap();
    assert_eq!(same_reviewed.source.reference, reference);
    assert_eq!(same_reviewed.commit, fetched);
    let mut same_target = original
        .create_handoff(
            &project,
            &same_root,
            "same-name",
            Some("upstream/release"),
            Some(&same_reviewed),
            None,
        )
        .unwrap()
        .target;
    assert_eq!(same_target.tree.base.as_deref(), Some("upstream/release"));
    assert_eq!(same_target.tree.start, fetched);
    assert!(same_target.tree.from_remote);
    let fork_tree = super::create_at(
        &target,
        &fork_root,
        "fork",
        &fetched,
        &Stop::default(),
        None,
    )
    .unwrap();
    assert_eq!(fork_tree.base.as_deref(), Some("main"));
    assert_eq!(fork_tree.start, fetched);
    assert!(fork_tree.from_remote);
    let fork_target = Target {
        project: project.clone(),
        root: fork_root.clone(),
        tree: fork_tree,
    };

    // Remove the remote completely so recovery cannot fetch.
    git(&project, &["remote", "remove", "upstream"]);
    assert_eq!(git(&project, &["remote"]), "");
    assert_eq!(git(&project, &["for-each-ref", "refs/remotes/"]), "");

    // Cleanly removed worktree + deleted topic branch with local main ahead.
    git(&project, &["worktree", "remove", root.to_str().unwrap()]);
    git(&project, &["branch", "-D", "topic"]);
    let Err(Unusable::Gone(why)) = validate(&target) else {
        panic!("not gone");
    };
    assert!(why.contains("the commit the thread started at"), "{why}");
    assert!(!why.contains("as it is now"), "{why}");
    target.tree = recreate(&target, None, &Stop::default()).unwrap().tree;
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), fetched);
    assert_eq!(fs::read(root.join("src/file")).unwrap(), b"initial");
    assert_eq!(target.tree.base.as_deref(), Some("main"));
    assert_eq!(target.tree.start, fetched);
    assert!(target.tree.from_remote);

    // Repeating recovery still preserves from_remote and refuses an empty folder.
    fs::remove_dir_all(&root).unwrap();
    // Keep the stale registration on purpose. The normal branch deletion
    // command refuses a branch that Git still associates with a worktree.
    git(
        &project,
        &["update-ref", "-d", "refs/heads/topic", &fetched],
    );
    fs::create_dir(&root).unwrap();
    assert!(recreate(&target, None, &Stop::default()).is_err());
    assert!(root.read_dir().unwrap().next().is_none());
    fs::remove_dir(&root).unwrap();
    target.tree = recreate(&target, None, &Stop::default()).unwrap().tree;
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), fetched);
    assert!(target.tree.from_remote);

    // Same-name local branch refs/heads/upstream/release is ahead of fetched,
    // with a stale worktree registration left behind.
    fs::remove_dir_all(&same_root).unwrap();
    git(
        &project,
        &["update-ref", "-d", "refs/heads/same-name", &fetched],
    );
    let Err(Unusable::Gone(why)) = validate(&same_target) else {
        panic!("same-name not gone");
    };
    assert!(why.contains("the commit the thread started at"), "{why}");
    assert!(!why.contains("as it is now"), "{why}");
    same_target.tree = recreate(&same_target, None, &Stop::default()).unwrap().tree;
    assert_eq!(git(&same_root, &["rev-parse", "HEAD"]), fetched);
    assert_eq!(fs::read(same_root.join("src/file")).unwrap(), b"initial");
    assert_eq!(same_target.tree.base.as_deref(), Some("upstream/release"));
    assert_eq!(same_target.tree.start, fetched);
    assert!(same_target.tree.from_remote);

    // A forked clone from create_at keeps from_remote and restores fetched too.
    fs::remove_dir_all(&fork_root).unwrap();
    git(&project, &["update-ref", "-d", "refs/heads/fork", &fetched]);
    let Err(Unusable::Gone(why)) = validate(&fork_target) else {
        panic!("fork not gone");
    };
    assert!(why.contains("the commit the thread started at"), "{why}");
    let fork_again = recreate(&fork_target, None, &Stop::default()).unwrap().tree;
    assert_eq!(git(&fork_root, &["rev-parse", "HEAD"]), fetched);
    assert_eq!(fork_again.base.as_deref(), Some("main"));
    assert_eq!(fork_again.start, fetched);
    assert!(fork_again.from_remote);
}

#[test]
fn worktree_from_remote_defaults_false_for_old_metadata_and_local_handoffs() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("local-handoff");
    let original = super::checkout_identity(&project).unwrap().unwrap();
    let pending = original
        .create_handoff(&project, &root, "local-topic", None, None, None)
        .unwrap();
    assert!(!pending.target.tree.from_remote);
    let mut json = serde_json::to_value(&pending.target.tree).unwrap();
    assert!(json.get("from_remote").is_none());
    assert!(
        !fs::read_to_string(&pending.marker)
            .unwrap()
            .contains("from_remote")
    );
    let _ = json.as_object_mut().unwrap().remove("from_remote");
    let old: Worktree = serde_json::from_value(json).unwrap();
    assert_eq!(old, pending.target.tree);
    assert!(!old.from_remote);
    assert!(
        serde_json::to_value(&old)
            .unwrap()
            .get("from_remote")
            .is_none()
    );

    // Ordinary local copies saved without from_remote keep recovering from base.
    commit(&project, "later", "two");
    let newest = git(&project, &["rev-parse", "main"]);
    let old_target = Target {
        project: project.clone(),
        root: root.clone(),
        tree: old,
    };
    git(&project, &["worktree", "remove", root.to_str().unwrap()]);
    git(&project, &["branch", "-D", "local-topic"]);
    let Err(Unusable::Gone(why)) = validate(&old_target) else {
        panic!("not gone");
    };
    assert!(why.contains("from main as it is now"), "{why}");
    // Before the first turn, a local handoff still needs exactly the commit
    // that the owner reviewed. An ordinary copy may use the newer base.
    let pending = Some(super::Restore::Handoff(&root));
    assert!(
        recreate(
            &old_target,
            Some(super::Restore::Handoff(&project)),
            &Stop::default()
        )
        .is_err()
    );
    let reviewed = recreate(&old_target, pending, &Stop::default()).unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old_target.tree.start);
    assert_eq!(reviewed.tree.start, old_target.tree.start);
    git(&project, &["worktree", "remove", root.to_str().unwrap()]);
    git(&project, &["branch", "-D", "local-topic"]);
    let again = recreate(&old_target, None, &Stop::default()).unwrap().tree;
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), newest);
    assert_eq!(again.start, newest);
    assert!(!again.from_remote);
}

#[test]
fn worktree_handoff_can_fetch_an_uncached_upstream_and_binds_recovery_to_that_choice() {
    let temp = tempdir().unwrap();
    let source = project(&temp);
    let remote_dir = tempdir().unwrap();
    let remote = project(&remote_dir);
    commit(&remote, "src/file", "published version");
    git(&remote, &["branch", "release"]);
    let selected = git(&remote, &["rev-parse", "refs/heads/release"]);
    git(
        &source,
        &["remote", "add", "upstream", remote.to_str().unwrap()],
    );
    git(&source, &["config", "branch.main.remote", "upstream"]);
    git(
        &source,
        &["config", "branch.main.merge", "refs/heads/release"],
    );
    let checkout = super::checkout_identity(&source).unwrap().unwrap();
    let root = source.with_file_name("handoff");
    let fetch = || {
        let branch = checkout.handoff_branch("topic", None).unwrap();
        assert_eq!(branch.reference, "refs/remotes/upstream/release");
        let tip = branch.fetch(&source, || false).unwrap();
        assert_eq!(tip.commit(), selected);
        tip.check_remote_tip(&source, || false).unwrap();
        tip.import_fetched(&source, || false).unwrap();
        tip
    };
    assert!(checkout.remote_handoff("topic", None).is_err());
    let first = fetch();
    let pending = checkout
        .create_handoff(&source, &root, "topic", None, Some(&first), None)
        .unwrap();
    assert_eq!(pending.target.tree.start, selected);
    assert_eq!(pending.target.tree.base.as_deref(), Some("main"));
    assert_eq!(
        fs::read(root.join("src/file")).unwrap(),
        b"published version"
    );
    assert_eq!(git(&source, &["for-each-ref", "refs/remotes/"]), "");
    assert!(!source.join(".git/FETCH_HEAD").exists());
    let claim = fs::read_to_string(&pending.marker).unwrap();
    assert!(!claim.contains(remote.to_str().unwrap()));
    assert_eq!(
        checkout
            .create_handoff(&source, &root, "topic", None, Some(&fetch()), None)
            .unwrap()
            .target,
        pending.target
    );
    git(
        &source,
        &["update-ref", "refs/remotes/upstream/release", &selected],
    );
    let cached = checkout.remote_handoff("topic", None).unwrap();
    assert!(
        checkout
            .create_handoff(&source, &root, "topic", None, Some(&cached), None)
            .is_err()
    );
}

#[test]
fn worktree_handoff_needs_a_real_tracking_branch_and_never_replays_it_as_local() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("handoff");
    let original = super::checkout_identity(&project).unwrap().unwrap();
    let review = |base| original.remote_handoff("topic", base);
    git(&project, &["remote", "add", "origin", "/missing/fixture"]);
    git(&project, &["tag", "origin/main"]);
    git(&project, &["branch", "origin/main"]);
    assert!(review(None).is_err());
    git(
        &project,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    for alias in ["HEAD", "alias"] {
        let reference = format!("refs/remotes/origin/{alias}");
        git(
            &project,
            &["symbolic-ref", &reference, "refs/remotes/origin/main"],
        );
    }
    for name in [
        "origin/HEAD",
        "origin/alias",
        "origin/main~1",
        "refs/remotes/origin/main",
        "origin/\u{202e}bad",
    ] {
        assert!(review(Some(name)).is_err(), "{name}");
    }
    let remote = review(None).unwrap();
    assert_eq!(remote.source.reference, "refs/remotes/origin/main");
    git(
        &project,
        &["update-ref", "refs/remotes/origin/release", "HEAD"],
    );
    assert!(original.remote_handoff("release", Some("release")).is_err());
    assert!(super::tip(&project, "release").unwrap().is_none());
    let pending = original
        .create_handoff(&project, &root, "topic", None, Some(&remote), None)
        .unwrap();
    assert!(
        original
            .create_handoff(&project, &root, "topic", None, None, None)
            .is_err()
    );
    assert!(
        original
            .create_handoff(&project, &root, "topic", Some("main"), Some(&remote), None)
            .is_err()
    );
    assert_eq!(
        git(&root, &["rev-parse", "HEAD"]),
        pending.target.tree.start
    );
}

#[test]
fn worktree_handoff_recovery_preserves_user_changes_and_rejects_changed_refs() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("handoff");
    git(&project, &["branch", "base"]);
    let retry = |base: Option<&str>| {
        super::checkout_identity(&project)
            .unwrap()
            .unwrap()
            .create_handoff(&project, &root, "topic", base, None, None)
    };
    let pending = retry(Some("base")).unwrap();
    assert!(retry(Some("main")).is_err());
    fs::write(root.join("extra"), "keep").unwrap();
    assert!(retry(Some("base")).is_err());
    assert_eq!(fs::read(root.join("extra")).unwrap(), b"keep");
    fs::remove_file(root.join("extra")).unwrap();
    git(&root, &["update-index", "--assume-unchanged", "src/file"]);
    fs::write(root.join("src/file"), "edit").unwrap();
    assert!(retry(Some("base")).is_err());
    assert_eq!(fs::read(root.join("src/file")).unwrap(), b"edit");
    git(
        &root,
        &["update-index", "--no-assume-unchanged", "src/file"],
    );
    git(&root, &["add", "src/file"]);
    assert!(retry(Some("base")).is_err());
    assert_eq!(git(&root, &["show", ":src/file"]), "edit");
    git(&root, &["restore", "--staged", "--worktree", "src/file"]);
    git(&root, &["switch", "-c", "different"]);
    assert!(retry(Some("base")).is_err());
    assert_eq!(git(&root, &["branch", "--show-current"]), "different");
    git(&root, &["switch", "topic"]);
    assert_eq!(retry(Some("base")).unwrap().target, pending.target);
    commit(&root, "src/file", "new work");
    assert!(retry(Some("base")).is_err());
    assert_eq!(git(&root, &["show", "HEAD:src/file"]), "new work");
}

#[test]
fn worktree_handoff_never_adopts_a_replaced_checkout() {
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("handoff");
    let original = super::checkout_identity(&project).unwrap().unwrap();
    let retry = || original.create_handoff(&project, &root, "topic", None, None, None);
    let pending = retry().unwrap();
    let second = tempdir().unwrap();
    let other = self::project(&second);
    assert!(
        super::checkout_identity(&other)
            .unwrap()
            .unwrap()
            .create_handoff(&other, &root, "topic", None, None, None)
            .is_err()
    );
    let previous = root.with_file_name("previous");
    fs::rename(&root, &previous).unwrap();
    fs::create_dir(&root).unwrap();
    for entry in previous.read_dir().unwrap() {
        let entry = entry.unwrap();
        fs::rename(entry.path(), root.join(entry.file_name())).unwrap();
    }
    assert!(retry().is_err());
    assert_eq!(
        git(&root, &["rev-parse", "HEAD"]),
        pending.target.tree.start
    );
    assert_eq!(fs::read(root.join("src/file")).unwrap(), b"initial");
}

#[test]
fn invalid_project_or_occupied_destination_cannot_create_a_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let nested = original.join("src");
    fs::create_dir(nested.join(".git")).expect("broken nested repository");
    assert!(discover(&nested).is_err());
    let root = original.with_file_name("occupied");
    assert!(create(&nested, &root, "task", None).is_err());
    fs::create_dir(&root).expect("occupied folder");
    fs::write(root.join("local"), "keep").expect("local file");
    assert!(create(&original, &root, "task", None).is_err());
    assert_eq!(
        fs::read_to_string(root.join("local")).expect("read"),
        "keep"
    );
    assert_eq!(
        git(&original, &["branch", "--format=%(refname:short)"]),
        "main"
    );
}

#[test]
fn a_failed_worktree_says_why_and_can_be_tried_again() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    git(&original, &["branch", "kept"]);
    let blocker = original.join(".git/worktrees");
    fs::write(&blocker, "").expect("a file where Git needs a folder");
    let root = original.with_file_name("threads").join("task");
    for name in ["task", "kept"] {
        let error = create(&original, &root, name, None).expect_err("no worktree");
        assert!(error.starts_with("fatal: "), "{error}");
    }
    // What Git began is gone, and a branch that was there before is not.
    assert_eq!(
        git(&original, &["for-each-ref", "--format=%(refname:short)"]),
        "kept\nmain"
    );
    fs::remove_file(&blocker).expect("repair");
    start(&original, "task");
}

#[test]
fn a_worktree_waits_for_one_that_is_being_made() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    start(&original, "first");
    // What Git leaves for a moment, between creating this file and filling it.
    let common = original.join(".git/worktrees/first/commondir");
    let filled = fs::read(&common).expect("commondir");
    fs::write(&common, "").expect("half made");
    let list = ["worktree", "list"].map(OsStr::new);
    let why = crate::git::command::run_to(&original, &list, crate::process::Limit::Complete(9999));
    let why = String::from_utf8(why.expect("Git").stderr).expect("text");
    assert!(why.contains("commondir"), "Git takes this now: {why}");
    let other = thread::spawn(move || {
        thread::sleep(std::time::Duration::from_millis(100));
        fs::write(common, filled).expect("made");
    });
    let second = start(&original, "second");
    other.join().expect("the other one");
    validate(&second).expect("usable");
}

#[test]
fn one_that_stays_half_made_is_said_and_no_branch_is_left() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    start(&original, "first");
    let common = original.join(".git/worktrees/first/commondir");
    fs::write(&common, "").expect("half made");
    let root = original.with_file_name("threads").join("second");
    let why = create(&original, &root, "second", None).expect_err("half made");
    assert!(why.contains("commondir"), "{why}");
    assert!(!root.exists());
    let branches = git(&original, &["for-each-ref", "--format=%(refname:short)"]);
    assert_eq!(branches.lines().collect::<Vec<_>>(), ["first", "main"]);
}

#[test]
fn exact_local_base_and_project_subfolder_survive_reopen() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let folder = original.join("src");
    let root = original.with_file_name("thread");
    git(&original, &["branch", "release"]);
    commit(&original, "src/file", "new");
    git(&original, &["tag", "release"]);
    git(&original, &["tag", "tag-only"]);
    for base in ["tag-only", "main~1", "missing", "HEAD", "-D"] {
        assert!(create(&folder, &root, "task", Some(base)).is_err());
    }
    for name in ["main", "bad name", "-D", "@{-1}"] {
        assert!(create(&folder, &root, name, None).is_err());
    }
    assert!(!root.exists());
    let tree = create(&folder, &root, "task", Some("release")).expect("create");
    let mut target = Target {
        project: folder,
        root,
        tree,
    };
    assert_eq!(target.tree.base.as_deref(), Some("release"));
    let cwd = validate(&target).expect("cwd");
    assert_eq!(cwd, target.root.join("src"));
    assert_eq!(
        fs::read_to_string(cwd.join("file")).expect("read"),
        "initial"
    );
    assert!(merge(&target).is_err());
    target.tree.subdir = "../original project/src".into();
    assert!(validate(&target).is_err());
    target.tree.subdir = "src".into();
    fs::rename(&cwd, target.root.join("moved")).expect("move");
    // The branch may have moved the folder, which leaves the whole checkout.
    assert_eq!(validate(&target).expect("cwd"), target.root);
    symlink(&target.project, &cwd).expect("symlink");
    assert!(validate(&target).is_err());
}

#[test]
fn missing_swapped_or_unregistered_checkout_never_falls_back() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let mut task = start(&original, "task");
    let other = tempdir().expect("temp");
    let foreign = start(&project(&other), "task");
    let intended = task.root.clone();
    let copy = intended.with_file_name("copy");
    fs::create_dir(&copy).expect("a copy of the folder");
    fs::copy(intended.join(".git"), copy.join(".git")).expect("copy the link to the repository");
    let link = intended.with_file_name("link");
    symlink(&intended, &link).expect("symlink");
    for wrong in [
        foreign.root,
        original.clone(),
        intended.join("src"),
        copy,
        link,
    ] {
        task.root = wrong;
        let refused = validate(&task).expect_err("the wrong folder");
        assert!(matches!(refused, Unusable::Other(_)), "{refused}");
    }
    task.root = intended;
    let start = task.tree.start.clone();
    task.tree.start = "--help".into();
    assert!(validate(&task).is_err());
    task.tree.start = start;
    let moved = task.root.with_file_name("moved");
    fs::rename(&task.root, &moved).expect("move");
    assert!(matches!(validate(&task), Err(Unusable::Gone(_))));
    task.root = moved;
    assert!(validate(&task).is_err());
}

#[test]
fn merge_fast_forwards_only_after_both_checkouts_are_clean() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    fs::write(task.root.join("src/file"), "pending").expect("edit");
    assert!(merge(&task).is_err());
    let reviewed = changes(&task).expect("review");
    commit(&task.root, "src/file", "finished");
    assert!(super::merge(&task, &reviewed, None, &Stop::default()).is_err());
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), task.tree.start);
    for staged in [false, true] {
        fs::write(original.join("src/file"), "keep").expect("edit");
        if staged {
            git(&original, &["add", "src/file"]);
        }
        let why = merge(&task).expect_err("an edit");
        assert!(why.contains("aren’t committed: src/file"), "{why}");
        assert_eq!(git(&original, &["rev-parse", "HEAD"]), task.tree.start);
        assert_eq!(
            fs::read_to_string(original.join("src/file")).expect("read"),
            "keep"
        );
    }
    git(
        &original,
        &["restore", "--staged", "--worktree", "src/file"],
    );
    merge(&task).expect("merge");
    assert_eq!(
        git(&original, &["rev-parse", "HEAD"]),
        git(&task.root, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        fs::read_to_string(original.join("src/file")).expect("read"),
        "finished"
    );
}

#[test]
fn concurrent_compatible_merges_keep_both_commits() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let one = start(&original, "one");
    let two = start(&original, "two");
    commit(&one.root, "first", "one");
    commit(&two.root, "second", "two");
    thread::scope(|s| {
        let other = s.spawn(|| merge(&one));
        merge(&two).expect("second merge");
        other.join().expect("thread").expect("first merge");
    });
    assert_eq!(git(&original, &["show", "HEAD:first"]), "one");
    assert_eq!(git(&original, &["show", "HEAD:second"]), "two");
    assert!(crate::git::changes(&one).expect("status").merged);
    assert!(crate::git::changes(&two).expect("status").merged);
    assert!(git(&original, &["status", "--porcelain"]).is_empty());
}

#[test]
fn conflict_leaves_original_head_index_and_files_unchanged() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&task.root, "src/file", "thread");
    commit(&original, "src/file", "original");
    let head = git(&original, &["rev-parse", "HEAD"]);
    assert_eq!(
        merge(&task).expect_err("conflict"),
        "main and this thread conflict in src/file. Ask the agent to merge main into this thread \
         and resolve that, then merge again."
    );
    assert_eq!(git(&original, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        fs::read_to_string(original.join("src/file")).expect("read"),
        "original"
    );
    assert!(git(&original, &["status", "--porcelain"]).is_empty());
    assert!(!original.join(".git/MERGE_HEAD").exists());
}

#[test]
fn divergent_merge_cannot_replace_ignored_local_files() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&original, ".gitignore", "local");
    fs::write(original.join("local"), "private").expect("ignored file");
    commit(&task.root, "local", "versioned");
    assert!(merge(&task).is_err());
    assert_eq!(
        fs::read_to_string(original.join("local")).expect("read"),
        "private"
    );
    assert!(git(&original, &["status", "--porcelain"]).is_empty());
    assert!(!original.join(".git/MERGE_HEAD").exists());
}

/// Everything a failed merge could change: the commit, the index, what Git says
/// about each file, and a merge left half done.
fn state(root: &Path) -> [String; 4] {
    [
        git(root, &["rev-parse", "HEAD"]),
        git(root, &["ls-files", "--stage"]),
        git(root, &["status", "--porcelain", "--ignored", "-uall"]),
        root.join(".git/MERGE_HEAD").exists().to_string(),
    ]
}

#[test]
fn a_merge_keeps_the_files_that_git_does_not_know() {
    for diverged in [false, true] {
        let temp = tempdir().expect("temp");
        let original = project(&temp);
        fs::write(original.join(".git/info/exclude"), "*.env\n").expect("ignore");
        let task = start(&original, "task");
        commit(&task.root, "src/file", "finished");
        commit(&task.root, "new", "theirs");
        if diverged {
            commit(&original, "other", "meanwhile");
        }
        let mine = ["list.txt", "src/notes", "secret.env"];
        for file in mine {
            fs::write(original.join(file), "mine").expect("own file");
        }
        merge(&task).expect("merge");
        let read = |file: &str| fs::read_to_string(original.join(file)).expect(file);
        assert_eq!([read("src/file"), read("new")], ["finished", "theirs"]);
        assert_eq!(mine.map(read), ["mine"; 3]);
    }
}

#[test]
fn a_merge_never_overwrites_a_file_that_git_does_not_know() {
    // What the user has, and what the thread adds.
    let clashes = [
        ("new", "new"),
        ("folder/new", "folder/new"),
        ("folder", "folder/new"),
        ("folder/deep/own", "folder"),
    ];
    for diverged in [false, true] {
        for ignored in [false, true] {
            for (mine, theirs) in clashes {
                let case = format!("{mine} {theirs} {diverged} {ignored}");
                let temp = tempdir().expect("temp");
                let original = project(&temp);
                let task = start(&original, "task");
                let below = |root: &Path, file: &str| {
                    fs::create_dir_all(root.join(file).parent().expect("folder")).expect(file)
                };
                below(&task.root, theirs);
                commit(&task.root, theirs, "theirs");
                commit(&task.root, "src/file", "finished");
                if diverged {
                    commit(&original, "other", "meanwhile");
                }
                if ignored {
                    let rule = original.join(".git/info/exclude");
                    fs::write(rule, "new\nfolder\n").expect("ignore");
                }
                below(&original, mine);
                fs::write(original.join(mine), "mine").expect("own file");
                let before = state(&original);
                let why = merge(&task).expect_err(&case);
                let place = if theirs.starts_with(mine) {
                    mine
                } else {
                    theirs
                };
                assert!(
                    why.contains(&format!("its own: {place}. ")),
                    "{case}: {why}"
                );
                assert_eq!(state(&original), before, "{case}");
                let read = |file: &str| fs::read_to_string(original.join(file)).expect(file);
                assert_eq!(
                    (read(mine), read("src/file")),
                    ("mine".into(), "initial".into())
                );
                // Out of the way, it goes.
                fs::rename(original.join(mine), original.join("moved")).expect("move away");
                if mine == "folder/deep/own" {
                    fs::remove_dir_all(original.join("folder")).expect("empty folders");
                }
                merge(&task).expect(&case);
                assert_eq!(
                    (read(theirs), read("moved")),
                    ("theirs".into(), "mine".into())
                );
            }
        }
    }
}

/// Only what Git doesn't know is in the way of a new file. The merge itself takes
/// the rest away.
#[test]
fn a_merge_can_put_a_file_where_a_folder_was_and_change_the_case_of_a_name() {
    for diverged in [false, true] {
        let temp = tempdir().expect("temp");
        let original = project(&temp);
        fs::create_dir(original.join("pages")).expect("folder");
        commit(&original, "pages/one", "one");
        commit(&original, "readme.md", "read");
        commit(&original, "plain", "file");
        let task = start(&original, "task");
        git(&task.root, &["rm", "-r", "--quiet", "pages", "plain"]);
        git(&task.root, &["mv", "readme.md", "README.md"]);
        commit(&task.root, "pages", "a file now");
        fs::create_dir(task.root.join("plain")).expect("folder");
        commit(&task.root, "plain/one", "a folder now");
        if diverged {
            commit(&original, "other", "meanwhile");
        }
        merge(&task).expect("merge");
        let read = |file: &str| fs::read_to_string(original.join(file)).expect(file);
        assert_eq!(
            [read("pages"), read("plain/one")],
            ["a file now", "a folder now"]
        );
        assert_eq!(git(&original, &["ls-files", "README.md"]), "README.md");
        assert_eq!(git(&original, &["status", "--porcelain"]), "");
    }
}

/// The branch a thread's folder is on, as every launch sees it.
fn branch_at_launch(target: &Target) -> Option<String> {
    let checked = Workspace::Worktree(target.clone()).check();
    checked.expect("usable").branch().map(str::to_owned)
}

#[test]
fn whatever_an_agent_does_to_its_branch_the_folder_stays_usable() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    assert_eq!(branch_at_launch(&task).as_deref(), Some("task"));
    git(&task.root, &["switch", "-c", "feature/x"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("feature/x"));
    git(&task.root, &["branch", "-m", "renamed"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("renamed"));
    // The first commit of the thread rewrites the one it started from.
    git(&task.root, &["commit", "--amend", "-m", "amended"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("renamed"));
    commit(&task.root, "src/file", "thread");
    commit(&original, "src/file", "original");
    let args = ["rebase", "main"].map(OsStr::new);
    assert!(super::git(&task.root, &args).is_err());
    assert_eq!(branch_at_launch(&task), None);
    assert_eq!(changes(&task).expect("changes").branch, None);
    assert!(
        merge(&task)
            .expect_err("rebasing")
            .contains("isn’t on a branch")
    );
    git(&task.root, &["rebase", "--abort"]);
    git(&task.root, &["switch", "--orphan", "empty"]);
    assert_eq!(branch_at_launch(&task).as_deref(), Some("empty"));
    assert_eq!(changes(&task).expect("changes").commits, 0);
}

#[test]
fn a_review_cannot_be_used_to_merge_into_another_base() {
    let temp = tempdir().unwrap();
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&task.root, "added", "reviewed");
    let reviewed = changes(&task).unwrap();
    git(&original, &["switch", "-c", "other"]);
    let mut redirected = task.clone();
    redirected.tree.base = Some("other".into());
    assert!(super::merge(&redirected, &reviewed, None, &Stop::default()).is_err());
    assert!(!original.join("added").exists());
    assert_eq!(git(&original, &["rev-parse", "other"]), task.tree.start);
    git(&original, &["switch", "main"]);
    super::merge(&task, &reviewed, None, &Stop::default()).unwrap();
    assert_eq!(
        fs::read_to_string(original.join("added")).unwrap(),
        "reviewed"
    );
}

#[test]
fn a_merge_takes_the_branch_the_thread_is_on_now() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    git(&task.root, &["switch", "-c", "feature/x"]);
    commit(&task.root, "first", "one");
    let reviewed = changes(&task).expect("review");
    assert_eq!(reviewed.branch.as_deref(), Some("feature/x"));
    // The same commit under another name is not what the user confirmed.
    git(&task.root, &["switch", "-c", "other"]);
    assert!(super::merge(&task, &reviewed, None, &Stop::default()).is_err());
    git(&task.root, &["switch", "feature/x"]);
    commit(&original, "second", "two");
    super::merge(&task, &reviewed, None, &Stop::default()).expect("merge");
    assert_eq!(
        git(&original, &["log", "-1", "--format=%s"]),
        "Merge branch 'feature/x'"
    );
}

#[test]
fn a_base_that_dropped_the_start_blocks_a_merge_only_until_a_rebase() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    commit(&original, "dropped", "dropped");
    let task = start(&original, "task");
    commit(&task.root, "first", "one");
    git(&original, &["reset", "--hard", "HEAD~1"]);
    // Nobody asked this thread to bring the commit back, or shows it as its own.
    let shown = changes(&task).expect("changes");
    assert_eq!((shown.commits, shown.files.len()), (1, 1));
    assert!(
        merge(&task)
            .expect_err("dropped")
            .contains("rebase this thread")
    );
    git(&task.root, &["rebase", "--onto", "main", "HEAD~1"]);
    merge(&task).expect("merge");
    assert!(!original.join("dropped").exists());
}

#[test]
fn a_hook_that_refuses_a_merge_leaves_the_project_as_it_was() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&task.root, "first", "one");
    commit(&original, "second", "two");
    let hooks = temp.path().join("hooks");
    fs::create_dir(&hooks).expect("hooks");
    globe_testing::script(
        &hooks.join("pre-merge-commit"),
        "#!/bin/sh\necho 'Tests failed'\nexit 1\n",
    );
    git(
        &original,
        &["config", "core.hooksPath", hooks.to_str().expect("path")],
    );
    fs::write(original.join("own"), "mine").expect("own file");
    let before = state(&original);
    let why = merge(&task).expect_err("refused");
    assert!(
        why.contains("Tests failed") && why.ends_with("Nothing was merged."),
        "{why}"
    );
    assert_eq!(state(&original), before);
    let own = fs::read_to_string(original.join("own")).expect("own file");
    assert_eq!(own, "mine");
}

#[test]
fn comparison_recovery_never_adopts_another_commit_or_overwrites_a_moved_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let pin = comparison_pin(&original).expect("pin");
    let task = start(&original, "attempt");
    git(
        &original,
        &["worktree", "remove", task.root.to_str().expect("path")],
    );
    commit(&original, "src/file", "newer");
    git(&original, &["branch", "-f", "attempt", "main"]);
    let restore = Some(super::Restore::Pinned(&pin));
    assert!(recreate(&task, restore, &Stop::default()).is_err());
    assert!(!task.root.exists());
    assert_eq!(
        git(&original, &["rev-parse", "attempt"]),
        git(&original, &["rev-parse", "main"])
    );
    git(&original, &["branch", "-d", "attempt"]);
    let again = recreate(&task, restore, &Stop::default()).expect("pinned copy");
    assert_eq!(again.tree, task.tree);
    pin.check(&Workspace::from(&task)).expect("same commit");
    assert_eq!(
        fs::read_to_string(task.root.join("src/file")).expect("file"),
        "initial"
    );
}

#[test]
fn a_deleted_folder_comes_back_on_its_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    commit(&task.root, "first", "one");
    fs::remove_dir_all(&task.root).expect("delete");
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(
        why.contains("Its branch task is still in the project"),
        "{why}"
    );
    // Somebody may have the branch open elsewhere by now.
    git(&original, &["worktree", "prune"]);
    git(&original, &["switch", "task"]);
    let busy = recreate(&task, None, &Stop::default()).expect_err("open elsewhere");
    assert!(
        busy.starts_with("task is open in another folder, /"),
        "{busy}"
    );
    git(&original, &["switch", "main"]);
    recreate(&task, None, &Stop::default()).expect("recreate");
    assert_eq!(
        fs::read_to_string(task.root.join("first")).expect("read"),
        "one"
    );
    // A folder that is there is never replaced.
    fs::write(task.root.join("first"), "newer").expect("edit");
    assert!(recreate(&task, None, &Stop::default()).is_err());
    assert_eq!(
        fs::read_to_string(task.root.join("first")).expect("read"),
        "newer"
    );

    fs::remove_dir_all(&task.root).expect("delete");
    git(&original, &["worktree", "prune"]);
    git(&original, &["branch", "-D", "task"]);
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("no branch task any more"), "{why}");
    recreate(&task, None, &Stop::default()).expect("recreate");
    assert_eq!(branch_at_launch(&task).as_deref(), Some("task"));
    assert_eq!(git(&task.root, &["rev-parse", "HEAD"]), task.tree.start);
}

/// People tidy up once a thread is merged. The next prompt must not begin with
/// the project as it was before that.
#[test]
fn a_merged_thread_that_was_tidied_up_goes_on_from_its_base() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let mut task = start(&original, "task");
    commit(&task.root, "first", "one");
    merge(&task).expect("merge");
    commit(&original, "later", "two");
    git(
        &original,
        &["worktree", "remove", task.root.to_str().expect("path")],
    );
    git(&original, &["branch", "-d", "task"]);
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("from main as it is now"), "{why}");
    task.tree = recreate(&task, None, &Stop::default())
        .expect("recreate")
        .tree;
    let newest = git(&original, &["rev-parse", "main"]);
    assert_eq!(git(&task.root, &["rev-parse", "HEAD"]), newest);
    assert_eq!(task.tree.start, newest);
    assert!(task.root.join("first").exists() && task.root.join("later").exists());

    // A base that was rewritten lacks what the thread began with.
    fs::remove_dir_all(&task.root).expect("delete");
    git(&original, &["worktree", "prune"]);
    git(&original, &["branch", "-D", "task"]);
    git(&original, &["reset", "-q", "--hard", "HEAD~1"]);
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("the commit the thread started at"), "{why}");
    recreate(&task, None, &Stop::default()).expect("recreate");
    assert_eq!(git(&task.root, &["rev-parse", "HEAD"]), newest);
}

/// The user can rename the branch in a terminal, and Globe hears of it only when
/// it looks at the folder again.
#[test]
fn a_deleted_folder_comes_back_on_the_branch_it_had_last() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let mut task = start(&original, "task");
    commit(&task.root, "first", "one");
    git(&task.root, &["branch", "-m", "tidy/name"]);
    fs::remove_dir_all(&task.root).expect("delete");
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    assert!(why.contains("Its branch tidy/name is still"), "{why}");
    task.tree = recreate(&task, None, &Stop::default())
        .expect("recreate")
        .tree;
    assert_eq!(task.tree.branch, "tidy/name");
    assert_eq!(branch_at_launch(&task).as_deref(), Some("tidy/name"));
    assert_eq!(
        fs::read_to_string(task.root.join("first")).expect("read"),
        "one"
    );
    assert_eq!(git(&original, &["branch", "--list", "task"]), "");
}

#[test]
fn a_folder_that_was_only_moved_can_go_back_with_all_it_had() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let task = start(&original, "task");
    fs::write(task.root.join("src/file"), "staged").expect("edit");
    git(&task.root, &["add", "src/file"]);
    let moved = original.with_file_name("moved");
    fs::rename(&task.root, &moved).expect("move");
    let Err(Unusable::Gone(why)) = validate(&task) else {
        panic!("not gone");
    };
    let place = task.root.display().to_string();
    assert!(
        why.contains("If you moved the folder") && why.contains(&place),
        "{why}"
    );
    fs::rename(&moved, &task.root).expect("move back");
    validate(&task).expect("usable again");
    assert_eq!(git(&task.root, &["show", ":src/file"]), "staged");
}

#[test]
fn a_project_with_a_branch_called_globe_can_have_threads() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    git(&original, &["branch", "globe"]);
    assert_eq!(start(&original, "globe/one").tree.branch, "globe-one");
    let root = original.with_file_name("two");
    let clash = create(&original, &root, "main/two", None).expect_err("clash");
    assert!(clash.contains("Choose another name"), "{clash}");
}

/// A project whose checkouts stop at one file until `release` is there. Returns
/// the file that says one got that far.
fn slow_checkout(original: &Path) -> PathBuf {
    let started = original.with_file_name("started");
    let release = original.with_file_name("release");
    fs::write(original.join(".gitattributes"), "slow filter=slow\n").expect("attributes");
    git(original, &["add", "."]);
    commit(original, "slow", "slow");
    let smudge = format!(
        "touch '{}'; {}; cat",
        started.display(),
        globe_testing::until(&format!("'{}'", release.display()))
    );
    git(original, &["config", "filter.slow.smudge", &smudge]);
    git(original, &["config", "filter.slow.clean", "cat"]);
    git(original, &["config", "filter.slow.required", "true"]);
    started
}

fn wait_for(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "no {}",
            path.display()
        );
        thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn waiting_for_another_checkout_can_be_stopped_without_starting_a_branch() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    // This other checkout shares the worktree registry, but its commit has
    // no slow filter. Left to itself the second copy would finish first.
    let other = start(&original, "other");
    let pin = comparison_pin(&other.root).expect("pin");
    let started = slow_checkout(&original);
    let root = original.with_file_name("second");
    let stop = Stop::default();
    let copy = |stop: &Stop| super::create(&other.root, &root, "second", Start::Pinned(&pin), stop);
    let (done, result) = std::sync::mpsc::channel();
    thread::scope(|scope| {
        let first = scope.spawn(|| start(&original, "first"));
        wait_for(&started);
        let second = scope.spawn(|| done.send(copy(&stop)).unwrap());
        let early = result.recv_timeout(std::time::Duration::from_millis(500));
        stop.now();
        let outcome = early.or_else(|_| result.recv_timeout(std::time::Duration::from_secs(5)));
        fs::write(original.with_file_name("release"), "").expect("release");
        first.join().expect("first checkout");
        second.join().expect("second checkout");
        assert_eq!(outcome.expect("checkout stopped"), Err("Stopped.".into()));
    });
    assert!(!root.exists());
    assert!(git(&original, &["branch", "--list", "second"]).is_empty());
    let retry = copy(&Stop::default()).expect("retry");
    assert_eq!(retry.start, pin.commit);
}

#[test]
fn a_stopped_checkout_leaves_nothing_behind() {
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let started = slow_checkout(&original);
    let root = original.with_file_name("threads").join("task");
    let stop = Stop::default();
    let made = thread::scope(|s| {
        let making = s.spawn(|| super::create(&original, &root, "task", None, &stop));
        wait_for(&started);
        stop.now();
        making.join().expect("thread")
    });
    assert_eq!(made, Err("Stopped.".into()));
    assert!(!root.exists());
    assert_eq!(
        git(&original, &["branch", "--format=%(refname:short)"]),
        "main"
    );
    fs::write(original.with_file_name("release"), "").expect("release");
    start(&original, "task");
}

#[test]
fn a_checkout_that_was_killed_is_cleared_for_the_next_try() {
    use std::os::unix::process::CommandExt;
    let temp = tempdir().expect("temp");
    let original = project(&temp);
    let started = slow_checkout(&original);
    let root = original.with_file_name("task");
    let mut killed = std::process::Command::new("/usr/bin/git")
        .current_dir(&original)
        .args(["worktree", "add", "-b", "globe/old", "--"])
        .args([root.as_os_str(), OsStr::new("main")])
        .process_group(0)
        .spawn()
        .expect("git");
    wait_for(&started);
    crate::process::stop_group(&mut killed).expect("kill");
    fs::write(original.with_file_name("release"), "").expect("release");
    assert!(root.read_dir().expect("half a checkout").next().is_some());
    let tree = create(&original, &root, "globe/new", None).expect("second try");
    assert_eq!(
        git(
            &original,
            &["branch", "--sort=refname", "--format=%(refname:short)"]
        ),
        "globe/new\nmain"
    );

    // One that finished before anyone noted it goes too, until it holds work.
    create(&original, &root, "globe/newer", None).expect("third try");
    fs::write(root.join("src/file"), "work").expect("edit");
    assert!(create(&original, &root, "globe/newest", None).is_err());
    assert_eq!(
        fs::read_to_string(root.join("src/file")).expect("read"),
        "work"
    );
    git(&root, &["commit", "-am", "work"]);
    assert!(create(&original, &root, "globe/newest", None).is_err());
    assert_eq!(tree.base.as_deref(), Some("main"));
}

#[test]
fn sparse_handoff_recovers_only_the_reviewed_selection_and_refuses_unsafe_merges() {
    use crate::git::{SparseCheckout, bring_home};
    let temp = tempdir().unwrap();
    let project = project(&temp);
    git(&project, &["config", "extensions.worktreeConfig", "true"]);
    fs::create_dir(project.join("other")).unwrap();
    commit(&project, "other/file", "excluded");
    let head = git(&project, &["rev-parse", "HEAD"]);
    let root = project.with_file_name("handoff");
    let source = super::checkout_identity(&project).unwrap().unwrap();
    let src = SparseCheckout::try_from(vec!["src".into()]).unwrap();
    let other = SparseCheckout::try_from(vec!["other".into()]).unwrap();
    let handoff = |sparse| source.create_handoff(&project, &root, "topic", None, None, sparse);
    let retry = || handoff(Some((&src, head.as_str())));
    let pending = retry().unwrap();
    assert!(pending.fresh);
    assert_eq!(git(&root, &["sparse-checkout", "list"]), "/src/");
    assert_eq!(git(&root, &["ls-files", "-v"]), "S other/file\nH src/file");
    assert!(!root.join("other").exists());
    assert!(handoff(None).is_err());
    assert!(handoff(Some((&other, head.as_str()))).is_err());
    assert!(!retry().unwrap().fresh);
    let full = project.with_file_name("full");
    let dense = source
        .create_handoff(&project, &full, "full", None, None, None)
        .unwrap();
    assert_eq!(fs::read(full.join("other/file")).unwrap(), b"excluded");
    assert_eq!(git(&full, &["ls-files", "-v"]), "H other/file\nH src/file");
    dense.finish_handoff();
    let target = pending.target;
    let rules = root.join(git(
        &root,
        &["rev-parse", "--git-path", "info/sparse-checkout"],
    ));
    fs::write(&rules, "/other/\n").unwrap();
    assert!(retry().is_err());
    assert!(validate(&target).is_err());
    assert!(!root.join("other").exists());
    fs::write(&rules, "/src/\n").unwrap();
    git(&root, &["update-index", "--assume-unchanged", "src/file"]);
    assert!(retry().is_err());
    git(
        &root,
        &["update-index", "--no-assume-unchanged", "src/file"],
    );
    assert!(retry().is_ok());
    fs::write(root.join("src/file"), "dirty").unwrap();
    assert!(retry().is_err());
    assert_eq!(fs::read(root.join("src/file")).unwrap(), b"dirty");
    let work = changes(&target).unwrap();
    assert!(bring_home(&target, &work, "partial", &Stop::default()).is_err());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&root, &["diff", "--cached", "--name-only"]), "");
    commit(&root, "src/file", "committed");
    assert!(merge(&target).is_err());
    assert_eq!(git(&project, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(project.join("other/file")).unwrap(), b"excluded");
    fs::rename(&root, root.with_file_name("kept")).unwrap();
    assert!(recreate(&target, None, &Stop::default()).is_err());
    assert!(!root.exists());
}

#[test]
fn sparse_handoff_refuses_unversioned_paths_changed_bases_and_inherited_configuration() {
    use crate::git::SparseCheckout;
    let temp = tempdir().unwrap();
    let project = project(&temp);
    let root = project.with_file_name("handoff");
    let source = super::checkout_identity(&project).unwrap().unwrap();
    let head = git(&project, &["rev-parse", "HEAD"]);
    let config = project.join(".git/config");
    let original = fs::read(&config).unwrap();
    let handoff = |name: &str, tip: &str| {
        let dirs = SparseCheckout::try_from(vec![name.to_owned()]).unwrap();
        source.create_handoff(&project, &root, "topic", None, None, Some((&dirs, tip)))
    };
    assert!(handoff("src", &head).is_err());
    assert_eq!(fs::read(&config).unwrap(), original);
    git(&project, &["config", "extensions.worktreeConfig", "true"]);
    fs::create_dir(project.join("local")).unwrap();
    symlink("src", project.join("linked")).unwrap();
    for name in ["src/file", "linked", "local", "missing", "SRC"] {
        assert!(handoff(name, &head).is_err(), "{name}");
    }
    assert!(handoff("src", &"0".repeat(40)).is_err());
    git(
        &project,
        &["config", "--worktree", "local.private", "parent only"],
    );
    let private = project.join(".git/config.worktree");
    let before = fs::read(&private).unwrap();
    assert!(handoff("src", &head).is_err());
    assert_eq!(fs::read(private).unwrap(), before);
    assert!(!root.exists());
    assert!(super::tip(&project, "topic").unwrap().is_none());
}
