use super::{capture, capture_repository, capture_with_additions};
use crate::git::{
    Workspace,
    project::tests::{run, website},
};
use crate::runtime::repositories::Approval;
use globe_testing::make_shareable;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

fn repository(base: &Path) -> (PathBuf, PathBuf, PathBuf, String) {
    let base = base.canonicalize().unwrap();
    let (repo, target) = website(&base);
    let store = base.join("profile");
    let project = base.join("project");
    fs::create_dir(&store).unwrap();
    fs::create_dir(&project).unwrap();
    (store, project, repo, target.tree.start)
}

fn profile(store: &Path, project: &Path, tracked: &[&Path], approved: &[&Approval]) {
    let file = store.join("spaces.json");
    let spaces = json!({"projects": [{"root": project, "profile": {
        "trackedRepositories": tracked, "agentRepositories": approved
    }}]});
    fs::write(&file, spaces.to_string()).unwrap();
    globe_testing::make_private(file);
}

#[test]
fn repository_capture_requires_current_tracking_and_local_agent_approval() {
    let temp = tempfile::tempdir().unwrap();
    let (store, project, repo, head) = repository(temp.path());
    let workspace = Workspace::repository(&repo).unwrap();
    let approval = Approval::new(&project, &workspace).unwrap();
    let modified = ["index.html".into()];
    let added = ["page.html".into()];
    fs::write(repo.join("index.html"), "intermediate\n").unwrap();
    fs::write(repo.join("page.html"), "welcome\n").unwrap();
    make_shareable(repo.join("page.html"));
    fs::write(repo.join("extra"), "unrelated\n").unwrap();
    run(&repo, &["add", "."]);
    fs::write(repo.join("index.html"), "final\n").unwrap();
    let index = fs::read(repo.join(".git/index")).unwrap();
    let selected = || capture_repository(&store, &project, &repo, &modified, &added);

    profile(&store, &project, &[&repo], &[]);
    assert!(selected().is_err());
    profile(&store, &project, &[], &[&approval]);
    assert!(selected().is_err());
    profile(&store, &project, &[&repo], &[&approval]);
    assert!(capture(&workspace, &modified).is_err());
    assert!(capture_with_additions(&approval.pinned_workspace(), &modified, &added).is_err());
    let patch = selected().unwrap();
    assert_eq!(patch.base, head);
    assert_eq!(patch.diff.matches("diff --git ").count(), 2);
    assert!(patch.diff.contains("\n-old\n"));
    assert!(patch.diff.contains("\n+final\n"));
    assert!(patch.diff.contains("\n--- /dev/null\n+++ b/page.html\n"));
    assert!(patch.diff.contains("\n+welcome\n"));
    assert!(!patch.diff.contains("intermediate"));
    assert!(!patch.diff.contains("unrelated"));
    assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);
    assert!(selected().unwrap() == patch);

    profile(&store, &project, &[&repo], &[]);
    assert!(selected().is_err());
}

#[test]
fn repository_capture_requires_fresh_review_after_project_or_checkout_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let (store, project, repo, _) = repository(temp.path());
    let approve = || {
        let workspace = Workspace::repository(&repo).unwrap();
        let approval = Approval::new(&project, &workspace).unwrap();
        profile(&store, &project, &[&repo], &[&approval]);
    };
    let selected = || capture_repository(&store, &project, &repo, &["index.html".into()], &[]);
    fs::write(repo.join("index.html"), "final\n").unwrap();
    approve();
    let first = selected().unwrap();
    fs::rename(&project, temp.path().join("old-project")).unwrap();
    fs::create_dir(&project).unwrap();
    assert!(selected().is_err());
    approve();
    let next = selected().unwrap();
    assert_eq!(first.diff, next.diff);
    assert_eq!(first.base, next.base);
    assert!(first != next);

    let old = temp.path().join("old-repo");
    fs::rename(&repo, &old).unwrap();
    fs::create_dir(&repo).unwrap();
    for name in [".git", "index.html"] {
        fs::rename(old.join(name), repo.join(name)).unwrap();
    }
    assert!(selected().is_err());
    approve();
    let replaced = selected().unwrap();
    assert_eq!(next.diff, replaced.diff);
    assert_eq!(next.base, replaced.base);
    assert!(next != replaced);
}

#[test]
fn repository_capture_only_accepts_fully_staged_shareable_additions() {
    let temp = tempfile::tempdir().unwrap();
    let (store, project, repo, _) = repository(temp.path());
    let workspace = Workspace::repository(&repo).unwrap();
    let approval = Approval::new(&project, &workspace).unwrap();
    profile(&store, &project, &[&repo], &[&approval]);
    let selected = |name: &str| capture_repository(&store, &project, &repo, &[], &[name.into()]);
    let page = repo.join("page.html");
    fs::write(&page, "first\n").unwrap();
    fs::write(repo.join("private.key"), "local only\n").unwrap();
    fs::write(repo.join("settings"), "password=example\n").unwrap();
    for name in ["page.html", "private.key", "settings"] {
        make_shareable(repo.join(name));
    }
    assert!(selected("page.html").is_err());
    run(
        &repo,
        &["add", "-f", "page.html", "private.key", "settings"],
    );
    assert!(selected("page.html").is_ok());
    assert!(selected("private.key").is_err());
    assert!(selected("settings").is_err());
    fs::write(&page, "other\n").unwrap();
    assert!(selected("page.html").is_err());
}

#[test]
fn captures_the_final_selected_edits_against_head_without_staging_them() {
    let temp = tempfile::tempdir().unwrap();
    let (root, target) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    fs::write(root.join("index.html"), "staged only\n").unwrap();
    fs::write(root.join("extra"), "unrelated\n").unwrap();
    run(&root, &["add", "."]);
    fs::write(root.join("index.html"), "final\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let selected = ["index.html".into()];
    let patch = capture(&workspace, &selected).unwrap();
    assert_eq!(patch.base, target.tree.start);
    assert!(
        patch
            .diff
            .starts_with("diff --git a/index.html b/index.html\n")
    );
    assert!(patch.diff.contains("\n-old\n"));
    assert!(patch.diff.contains("\n+final\n"));
    assert!(!patch.diff.contains("staged only"));
    assert!(!patch.diff.contains("unrelated"));
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("index.html")).unwrap(), b"final\n");
    assert!(capture(&workspace, &selected).unwrap() == patch);
}

#[test]
fn only_explicitly_selected_new_files_join_the_reviewed_edits() {
    let temp = tempfile::tempdir().unwrap();
    let (root, target) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    fs::create_dir(root.join("pages")).unwrap();
    fs::write(root.join("pages/new page.html"), "Welcome\n").unwrap();
    make_shareable(root.join("pages/new page.html"));
    fs::write(root.join("extra"), "unrelated\n").unwrap();
    fs::write(root.join("index.html"), "intermediate\n").unwrap();
    run(&root, &["add", "."]);
    fs::write(root.join("index.html"), "final\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let modified = ["index.html".into()];
    let added = ["pages/new page.html".into()];
    let patch = capture_with_additions(&workspace, &modified, &added).unwrap();
    assert_eq!(patch.base, target.tree.start);
    assert_eq!(patch.diff.matches("diff --git ").count(), 2);
    assert!(patch.diff.contains("\n+final\n"));
    assert!(!patch.diff.contains("intermediate"));
    assert!(!patch.diff.contains("unrelated"));
    assert!(patch.diff.contains(
        "diff --git a/pages/new page.html b/pages/new page.html\nnew file mode 100644\n"
    ));
    assert!(
        patch
            .diff
            .contains("\n--- /dev/null\n+++ b/pages/new page.html")
    );
    assert!(patch.diff.contains("\n+Welcome\n"));
    let only = capture_with_additions(&workspace, &[], &added).unwrap();
    assert_eq!(only.diff.matches("diff --git ").count(), 1);
    assert!(only.diff.contains("\n+Welcome\n"));
    assert!(
        capture_with_additions(&workspace, &modified, &[]).unwrap()
            == capture(&workspace, &modified).unwrap()
    );
    assert!(capture(&workspace, &added).is_err());
    assert!(capture_with_additions(&workspace, &[], &modified).is_err());
    assert!(capture_with_additions(&workspace, &modified, &modified).is_err());
    assert!(capture_with_additions(&workspace, &[], &[]).is_err());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[test]
fn new_files_must_still_match_the_reviewed_stage_zero_blob_and_mode() {
    let temp = tempfile::tempdir().unwrap();
    let (root, target) = website(temp.path());
    let workspace = Workspace::from(&target);
    let checkout = &target.root;
    let file = checkout.join("added");
    let added = ["added".into()];
    let capture_new = || capture_with_additions(&workspace, &[], &added);
    fs::write(&file, "first\n").unwrap();
    make_shareable(&file);
    assert!(capture_new().is_err());
    run(checkout, &["add", "-N", "added"]);
    assert!(capture_new().is_err());
    run(checkout, &["add", "added"]);
    let first = capture_new().unwrap();
    assert!(capture_new().unwrap() == first);
    fs::write(&file, "other\n").unwrap();
    assert!(capture_new().is_err());
    run(checkout, &["add", "added"]);
    let second = capture_new().unwrap();
    assert!(first != second);
    assert!(second.diff.contains("\n+other\n"));
    run(checkout, &["config", "core.filemode", "false"]);
    run(checkout, &["update-index", "--chmod=+x", "added"]);
    assert!(capture_new().is_err());
    run(checkout, &["restore", "--staged", "added"]);
    assert!(capture_new().is_err());
    assert!(!root.join("added").exists());
}

#[test]
fn git_normalization_cannot_hide_unstaged_bytes_in_an_addition() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    fs::write(root.join(".gitattributes"), "added text eol=lf\n").unwrap();
    fs::write(root.join("added"), "first\n").unwrap();
    make_shareable(root.join("added"));
    run(&root, &["add", "added"]);
    let added = ["added".into()];
    assert!(capture_with_additions(&workspace, &[], &added).is_ok());
    fs::write(root.join("added"), "first\r\n").unwrap();
    assert!(capture_with_additions(&workspace, &[], &added).is_err());
}

#[test]
fn one_unsafe_new_file_refuses_the_whole_patch_even_if_force_added() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    fs::create_dir(root.join("ignored")).unwrap();
    fs::create_dir(root.join(".aws")).unwrap();
    fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
    fs::write(root.join("index.html"), "updated\n").unwrap();
    fs::write(root.join("safe"), "safe\n").unwrap();
    make_shareable(root.join("safe"));
    let cases = [
        ("ignored/config", "ignored by the project\n"),
        (".aws/config", "local profile\n"),
        ("id_ed25519", "local settings\n"),
        (".env.production", "configuration\n"),
        ("app.p12", "certificate\n"),
        ("vault.age", "protected\n"),
        ("data.yml", "value: ENC[AES256_GCM,data:abc]\n"),
        ("vault", "$ANSIBLE_VAULT;1.1;AES256\n"),
        ("settings", "password=example\n"),
        ("binary", "data\0bytes"),
        ("merge", "<<<<<<< HEAD\na\n=======\nb\n>>>>>>> other\n"),
        ("empty", ""),
        (".gitmodules", "# metadata\n"),
    ];
    for (name, text) in cases {
        fs::write(root.join(name), text).unwrap();
        make_shareable(root.join(name));
    }
    symlink("safe", root.join("pointer")).unwrap();
    fs::write(root.join("linked"), "linked\n").unwrap();
    make_shareable(root.join("linked"));
    fs::hard_link(root.join("linked"), temp.path().join("also-linked")).unwrap();
    fs::write(root.join("personal"), "owner only\n").unwrap();
    fs::set_permissions(root.join("personal"), fs::Permissions::from_mode(0o600)).unwrap();
    run(&root, &["add", "-f", "."]);
    let modified = ["index.html".into()];
    assert!(capture_with_additions(&workspace, &modified, &["safe".into()]).is_ok());
    for name in cases
        .into_iter()
        .map(|(name, _)| name)
        .chain(["pointer", "linked", "personal"])
    {
        let result = capture_with_additions(&workspace, &modified, &["safe".into(), name.into()]);
        assert!(result.is_err(), "{name}");
    }
}

#[test]
fn a_staged_addition_cannot_bypass_ignore_or_encryption_rules_during_review() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    fs::write(root.join("notes"), "review this\n").unwrap();
    make_shareable(root.join("notes"));
    run(&root, &["add", "notes"]);
    let capture_new = || capture_with_additions(&workspace, &[], &["notes".into()]);
    assert!(capture_new().is_ok());
    fs::write(root.join(".git/info/exclude"), "notes\n").unwrap();
    assert!(capture_new().is_err());
    fs::write(root.join(".git/info/exclude"), "").unwrap();
    let attributes = root.join(".gitattributes");
    fs::write(&attributes, "notes filter=git-crypt diff=git-crypt\n").unwrap();
    run(&root, &["add", ".gitattributes"]);
    run(
        &root,
        &["config", "filter.git-crypt.clean", "touch ran; cat"],
    );
    assert!(capture_new().is_err());
    fs::write(&attributes, "").unwrap();
    assert!(capture_new().is_err());
    assert!(!root.join("ran").exists());
}

#[test]
fn an_invalid_or_unchanged_path_refuses_the_entire_selection() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    fs::create_dir(root.join("site")).unwrap();
    for name in ["site/a page.html", "site/steady", ".ENV.local", "binary"] {
        fs::write(root.join(name), "before\n").unwrap();
    }
    run(&root, &["add", "-f", "."]);
    run(&root, &["commit", "-m", "More pages"]);
    for name in ["index.html", "site/a page.html", ".ENV.local", "untracked"] {
        fs::write(root.join(name), "after\n").unwrap();
    }
    fs::write(root.join("binary"), b"binary\0bytes").unwrap();
    let both = ["site/a page.html".into(), "index.html".into()];
    let patch = capture(&workspace, &both).unwrap();
    assert!(
        patch
            .diff
            .contains("diff --git a/site/a page.html b/site/a page.html\n")
    );
    assert!(
        patch
            .diff
            .contains("diff --git a/index.html b/index.html\n")
    );
    assert!(capture(&workspace, &[]).is_err());
    for name in [
        "",
        "index.html",
        "./index.html",
        "site/../index.html",
        "site//a page.html",
        ":/index.html",
        "*.html",
        "site",
        ".git/config",
        ".ENV.local",
        "untracked",
        "site/steady",
        "binary",
    ] {
        assert!(
            capture(&workspace, &["index.html".into(), name.into()]).is_err(),
            "{name}"
        );
    }
    run(&root, &["add", "site/a page.html"]);
    fs::write(root.join("site/a page.html"), "before\n").unwrap();
    assert!(capture(&workspace, &both).is_err());
}

#[test]
fn nested_checkouts_and_links_cannot_supply_tracked_paths() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    let child = root.join("site");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("page"), "initial\n").unwrap();
    run(&root, &["add", "."]);
    run(&root, &["commit", "-m", "Site"]);
    fs::write(child.join("page"), "edited\n").unwrap();
    let selected = ["site/page".into()];
    assert!(capture(&workspace, &selected).is_ok());
    run(&child, &["init", "-q"]);
    assert!(capture(&workspace, &selected).is_err());
    let moved = temp.path().join("moved");
    fs::rename(&child, &moved).unwrap();
    fs::rename(moved.join(".git"), temp.path().join("admin")).unwrap();
    symlink(&moved, &child).unwrap();
    assert!(capture(&workspace, &selected).is_err());
    fs::remove_file(root.join("index.html")).unwrap();
    symlink(moved.join("page"), root.join("index.html")).unwrap();
    assert!(capture(&workspace, &["index.html".into()]).is_err());
}

#[test]
fn equal_text_on_another_branch_or_in_a_replaced_checkout_needs_fresh_review() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let root = &target.root;
    let workspace = Workspace::from(&target);
    let selected = ["index.html".into()];
    fs::write(root.join("index.html"), "final\n").unwrap();
    let first = capture(&workspace, &selected).unwrap();
    run(root, &["switch", "-c", "another"]);
    let next = capture(&workspace, &selected).unwrap();
    assert_eq!(first.diff, next.diff);
    assert_eq!(first.base, next.base);
    assert!(first != next);

    let workspace = Workspace::Project(project.clone());
    fs::write(project.join("index.html"), "final\n").unwrap();
    let first = capture(&workspace, &selected).unwrap();
    let previous = temp.path().join("previous");
    fs::rename(&project, &previous).unwrap();
    fs::create_dir(&project).unwrap();
    for path in [".git", "index.html"] {
        fs::rename(previous.join(path), project.join(path)).unwrap();
    }
    let next = capture(&workspace, &selected).unwrap();
    assert_eq!(first.diff, next.diff);
    assert_eq!(first.base, next.base);
    assert!(first != next);
}

#[test]
fn the_whole_diff_must_be_bounded_shareable_text_without_running_helpers() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    let file = root.join("index.html");
    let selected = ["index.html".into()];
    fs::write(&file, "rendered locally\n").unwrap();
    fs::write(
        root.join(".gitattributes"),
        "index.html filter=local diff=local\n",
    )
    .unwrap();
    for key in [
        "filter.local.clean",
        "diff.local.textconv",
        "diff.external",
        "core.fsmonitor",
    ] {
        run(&root, &["config", key, "touch ran; cat"]);
    }
    let patch = capture(&workspace, &selected).unwrap();
    assert!(patch.diff.contains("+rendered locally\n"));
    assert!(!root.join("ran").exists());
    for text in [
        "password=example\n",
        "<<<<<<< HEAD\na\n=======\nb\n>>>>>>> topic\n",
    ] {
        fs::write(&file, text).unwrap();
        assert!(capture(&workspace, &selected).is_err());
    }
    fs::write(&file, "x\n".repeat(17_000)).unwrap();
    assert!(capture(&workspace, &selected).is_err());
    fs::write(&file, "plain text\n").unwrap();
    fs::write(root.join(".gitattributes"), "index.html -diff\n").unwrap();
    assert!(capture(&workspace, &selected).is_err());
    assert!(!root.join("ran").exists());
}

#[test]
fn refuses_overflow_and_ambiguous_index_entries_instead_of_dropping_paths() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    let paths: Vec<_> = (0..13).map(|i| format!("file{i}")).collect();
    for name in &paths {
        fs::write(root.join(name), "base\n").unwrap();
    }
    run(&root, &["add", "."]);
    run(&root, &["commit", "-m", "Files"]);
    for name in &paths {
        fs::write(root.join(name), "changed\n").unwrap();
    }
    fs::write(root.join("new"), "new text\n").unwrap();
    make_shareable(root.join("new"));
    run(&root, &["add", "file0", "new"]);
    let added = ["new".into()];
    assert!(capture_with_additions(&workspace, &paths[..11], &added).is_ok());
    assert!(capture_with_additions(&workspace, &paths[..12], &added).is_err());
    run(&root, &["update-index", "--skip-worktree", "new"]);
    assert!(capture_with_additions(&workspace, &paths[..1], &added).is_err());
    assert!(capture(&workspace, &paths[..12]).is_ok());
    assert!(capture(&workspace, &paths).is_err());
    run(&root, &["update-index", "--assume-unchanged", "file0"]);
    fs::write(root.join("file0"), "hidden from Git\n").unwrap();
    assert!(capture(&workspace, &paths[..12]).is_err());
}

#[test]
fn additions_and_modifications_share_one_complete_diff_budget() {
    let temp = tempfile::tempdir().unwrap();
    let (root, _) = website(temp.path());
    let workspace = Workspace::Project(root.clone());
    fs::write(root.join("index.html"), "page\n".repeat(5000)).unwrap();
    fs::write(root.join("added"), "note\n".repeat(5000)).unwrap();
    make_shareable(root.join("added"));
    run(&root, &["add", "added"]);
    let modified = ["index.html".into()];
    let added = ["added".into()];
    assert!(capture(&workspace, &modified).is_ok());
    assert!(capture_with_additions(&workspace, &[], &added).is_ok());
    assert!(capture_with_additions(&workspace, &modified, &added).is_err());
}

#[test]
fn clearing_conflict_markers_does_not_resolve_an_unmerged_index() {
    let temp = tempfile::tempdir().unwrap();
    let (root, target) = website(temp.path());
    for (checkout, side) in [(&root, "project\n"), (&target.root, "thread\n")] {
        fs::write(checkout.join("index.html"), side).unwrap();
        run(checkout, &["commit", "-am", "Edit the page"]);
    }
    let merge = ["merge", &target.tree.branch].map(std::ffi::OsStr::new);
    assert!(crate::git::command::git(&root, &merge).is_err());
    fs::write(root.join("index.html"), "both\n").unwrap();
    fs::write(root.join("added"), "new page\n").unwrap();
    make_shareable(root.join("added"));
    run(&root, &["add", "added"]);
    let workspace = Workspace::Project(root);
    assert!(capture_with_additions(&workspace, &[], &["added".into()]).is_err());
    assert!(capture(&workspace, &["index.html".into()]).is_err());
}
