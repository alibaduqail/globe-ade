use super::{git, keep, read, tempdir, thread, write};
use crate::git::rewind;
use std::fs;

#[test]
fn restore_only_the_reviewed_worktree_text_and_keep_its_head_and_index() {
    let temp = tempdir().unwrap();
    let target = thread(temp.path());
    let root = &target.root;
    let before = keep(&target).unwrap();
    write(root, "page", "two");
    write(root, "old", "replaced");
    git(root, &["commit", "-qam", "reply"]);
    let after = keep(&target).unwrap();
    let review = rewind::review(&target, &before, &after).unwrap();
    assert_eq!(review.paths, ["old", "page"]);
    let refused = rewind::restore(
        &target,
        &before,
        &after,
        &review.receipt,
        || Ok(()),
        || Err("save failed".into()),
    );
    assert!(refused.unwrap_err().contains("save failed"));
    assert_eq!(read(root, "page").unwrap(), "two");
    assert_eq!(read(root, "old").unwrap(), "replaced");
    let updated = rewind::review(&target, &before, &after).unwrap();
    rewind::restore(
        &target,
        &before,
        &after,
        &updated.receipt,
        || Ok(()),
        || Ok(()),
    )
    .unwrap();
    assert_eq!(read(root, "page").unwrap(), "one");
    assert_eq!(read(root, "old").unwrap(), "goes");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), after.primary.head);
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(read(&target.project, "page").unwrap(), "one");
}

#[test]
fn refuse_dirty_replaced_or_unreviewable_files_before_a_single_write() {
    let temp = tempdir().unwrap();
    let target = thread(temp.path());
    let root = &target.root;
    let before = keep(&target).unwrap();
    write(root, "page", "two");
    git(root, &["commit", "-qam", "reply"]);
    let after = keep(&target).unwrap();
    let review = rewind::review(&target, &before, &after).unwrap();
    let refuse = || {
        assert!(
            rewind::restore(
                &target,
                &before,
                &after,
                &review.receipt,
                || Ok(()),
                || panic!("saved an unsafe edit")
            )
            .is_err()
        )
    };
    write(root, "page", "personal");
    refuse();
    assert_eq!(read(root, "page").unwrap(), "personal");
    write(root, "page", "two");
    write(root, "old", "staged");
    git(root, &["add", "old"]);
    refuse();
    assert_eq!(read(root, "old").unwrap(), "staged");
    git(root, &["restore", "--staged", "--worktree", "old"]);
    write(root, "another", "new");
    assert!(rewind::review(&target, &before, &after).is_err());
    fs::remove_file(root.join("another")).unwrap();
    write(root, "replacement", "two");
    fs::rename(root.join("replacement"), root.join("page")).unwrap();
    refuse();
    fs::hard_link(root.join("page"), temp.path().join("alias")).unwrap();
    assert!(rewind::review(&target, &before, &after).is_err());
    assert_eq!(read(root, "page").unwrap(), "two");
}

#[test]
fn the_index_must_be_available_and_the_last_checkpoint_must_still_be_the_tip() {
    let temp = tempdir().unwrap();
    let target = thread(temp.path());
    let root = &target.root;
    let before = keep(&target).unwrap();
    write(root, "page", "reply");
    git(root, &["commit", "-qam", "reply"]);
    let after = keep(&target).unwrap();
    let review = rewind::review(&target, &before, &after).unwrap();
    let index = root.join(git(root, &["rev-parse", "--git-path", "index"]));
    let lock = index.with_extension("lock");
    fs::write(&lock, "in use").unwrap();
    let restore = || {
        rewind::restore(
            &target,
            &before,
            &after,
            &review.receipt,
            || Ok(()),
            || panic!("stale review"),
        )
    };
    assert!(restore().is_err());
    assert_eq!(fs::read_to_string(&lock).unwrap(), "in use");
    fs::remove_file(lock).unwrap();
    git(root, &["commit", "--allow-empty", "-qm", "external commit"]);
    assert!(restore().is_err());
    assert!(rewind::review(&target, &before, &after).is_err());
    assert_eq!(read(root, "page").unwrap(), "reply");
}

#[test]
fn a_failed_save_never_overwrites_a_concurrent_edit_during_recovery() {
    let temp = tempdir().unwrap();
    let target = thread(temp.path());
    let root = &target.root;
    let before = keep(&target).unwrap();
    write(root, "page", "reply");
    write(root, "old", "new");
    git(root, &["commit", "-qam", "reply"]);
    let after = keep(&target).unwrap();
    let review = rewind::review(&target, &before, &after).unwrap();
    let result = rewind::restore(
        &target,
        &before,
        &after,
        &review.receipt,
        || Ok(()),
        || {
            write(root, "page", "outside");
            Err("archive full".into())
        },
    );
    assert!(result.unwrap_err().contains("page"));
    assert_eq!(read(root, "page").unwrap(), "outside");
    assert_eq!(read(root, "old").unwrap(), "new");
}

#[test]
fn a_clean_checkout_must_still_have_its_original_project_subfolder() {
    let temp = tempdir().unwrap();
    let mut target = thread(temp.path());
    target.project.push("app");
    target.tree.subdir = "app".into();
    fs::create_dir(&target.project).unwrap();
    let cwd = target.root.join("app");
    write(&cwd, "page", "saved");
    git(&target.root, &["add", "app/page"]);
    git(&target.root, &["commit", "-qm", "project folder"]);
    let kept = keep(&target).unwrap();
    kept.verify_clean_checkout(&target).unwrap();
    let moved = target.root.with_file_name("moved");
    fs::rename(&cwd, &moved).unwrap();
    assert!(kept.verify_clean_checkout(&target).is_err());
    write(&cwd, "page", "saved");
    assert!(git(&target.root, &["status", "--porcelain"]).is_empty());
    assert!(kept.verify_clean_checkout(&target).is_err());
    assert!(!kept.same_scope(&keep(&target).unwrap()));
}

#[test]
fn a_rewind_checks_every_private_repository_before_writing_and_recovers_as_one() {
    use crate::git::{NestedWorktree, Stop, diff, during_turn};
    let temp = tempdir().unwrap();
    let target = thread(temp.path());
    let root = &target.root;
    let stop = Stop::default();
    let sibling = root.with_file_name("unrelated");
    fs::create_dir(&sibling).unwrap();
    git(&sibling, &["init", "-q"]);
    write(&sibling, "page", "personal");
    let names = ["packages/api", "packages/site"];
    write(root, ".gitignore", "packages/site/\n");
    git(root, &["commit", "-qam", "one child is ignored"]);
    for name in names {
        let project = target.project.join(name);
        fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["config", "user.name", "Globe"]);
        git(&project, &["config", "user.email", "test@example.invalid"]);
        write(&project, "page", "original");
        git(&project, &["add", "page"]);
        git(&project, &["commit", "-qm", "start"]);
        NestedWorktree::plan(&target, &project)
            .unwrap()
            .create(&stop)
            .unwrap();
        write(&project, "page", "outside");
    }
    let before = keep(&target).unwrap();
    assert_eq!(
        before.verify_clean_checkout(&target).unwrap(),
        git(root, &["rev-parse", "HEAD"])
    );
    assert!(before.single_repository().is_err());
    for name in ["", "packages/api", "packages/site"] {
        write(&root.join(name), "page", "reply");
        git(&root.join(name), &["commit", "-qam", "reply"]);
    }
    let after = keep(&target).unwrap();
    let after = serde_json::from_slice(&serde_json::to_vec(&after).unwrap()).unwrap();
    let review = || rewind::review(&target, &before, &after).unwrap();
    let reviewed = review();
    assert_eq!(
        reviewed.paths,
        ["page", "packages/api/page", "packages/site/page"]
    );
    let inode = || {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(root.join("page")).unwrap().ino()
    };
    let first = inode();
    let denied = rewind::restore(
        &target,
        &before,
        &after,
        &reviewed.receipt,
        || Err("shared".into()),
        || panic!("denied"),
    );
    assert_eq!(denied.as_ref().err().map(String::as_str), Some("shared"));
    assert_eq!(inode(), first);
    write(root, "packages/site/page", "saved later");
    assert!(after.verify_clean_checkout(&target).is_err());
    let dirty = keep(&target).unwrap();
    let (files, omitted) =
        during_turn(&target, &before, &after, &super::stores(&target), &stop).unwrap();
    assert_eq!(omitted, 0);
    assert_eq!(files.len(), 3);
    let mut foreign = after.clone();
    foreign.repositories.get_mut("packages/api").unwrap().store = "foreign".into();
    assert!(!foreign.belongs_to("thread"));
    assert!(during_turn(&target, &before, &foreign, &super::stores(&target), &stop).is_err());
    for change in &files {
        let patch = diff(&target, change).unwrap().patch.unwrap();
        assert!(
            patch.contains("+reply") && !patch.contains("saved later"),
            "{patch}"
        );
    }
    assert!(
        rewind::restore(
            &target,
            &before,
            &after,
            &reviewed.receipt,
            || Ok(()),
            || panic!("stale")
        )
        .is_err()
    );
    assert_eq!(inode(), first);
    assert_eq!(read(root, "packages/site/page").unwrap(), "saved later");
    write(root, "packages/site/page", "reply");
    assert!(dirty.verify_clean_checkout(&target).is_err());
    after.verify_clean_checkout(&target).unwrap();
    let api = root.join("packages/api");
    git(&api, &["switch", "-q", "-c", "other"]);
    assert!(after.verify_clean_checkout(&target).is_err());
    git(&api, &["switch", "-q", &target.tree.branch]);
    assert!(
        rewind::restore(
            &target,
            &before,
            &after,
            &review().receipt,
            || Ok(()),
            || Err("archive full".into())
        )
        .is_err()
    );
    for path in &reviewed.paths {
        assert_eq!(read(root, path).unwrap(), "reply");
    }
    rewind::restore(
        &target,
        &before,
        &after,
        &review().receipt,
        || Ok(()),
        || Ok(()),
    )
    .unwrap();
    assert_eq!(read(root, "page").unwrap(), "one");
    for name in names {
        assert_eq!(read(&root.join(name), "page").unwrap(), "original");
        assert_eq!(read(&target.project.join(name), "page").unwrap(), "outside");
        assert_eq!(
            git(&root.join(name), &["diff", "--cached", "--name-only"]),
            ""
        );
    }
    assert_eq!(read(&sibling, "page").unwrap(), "personal");
}

#[test]
fn rewind_a_private_companion_after_restart_and_never_touch_its_source() {
    use crate::git::{NestedWorktree, Stop};
    let temp = tempdir().unwrap();
    let parent = thread(temp.path());
    let stop = Stop::default();
    let source = parent.project.with_file_name("web");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "user.name", "Globe"]);
    git(&source, &["config", "user.email", "test@example.invalid"]);
    write(&source, "home", "welcome");
    git(&source, &["add", "home"]);
    git(&source, &["commit", "-qm", "start"]);
    let head = git(&source, &["rev-parse", "HEAD"]);
    write(&source, "home", "staged");
    git(&source, &["add", "home"]);
    write(&source, "home", "personal");
    let plan = NestedWorktree::plan_independent(&parent, &source).unwrap();
    let pin = plan.create_independent(&stop).unwrap();
    let mut target = parent.with_companion(pin).unwrap();
    let child = target.root.join("repos/web");
    let before = keep(&target).unwrap();
    assert_eq!(before.repositories().collect::<Vec<_>>(), ["repos/web"]);
    for (root, file) in [(&target.root, "page"), (&child, "home")] {
        write(root, file, "reply");
        git(root, &["commit", "-qam", "reply"]);
    }
    let after = keep(&target).unwrap();
    target.tree = serde_json::from_slice(&serde_json::to_vec(&target.tree).unwrap()).unwrap();
    let review = || rewind::review(&target, &before, &after);
    let reviewed = review().unwrap();
    assert_eq!(reviewed.paths, ["page", "repos/web/home"]);
    let restore = |receipt: &[u8; 32], save: fn() -> Result<(), String>| {
        rewind::restore(&target, &before, &after, receipt, || Ok(()), save)
    };
    assert!(
        restore(&reviewed.receipt, || Err("archive failed".into()))
            .unwrap_err()
            .contains("archive failed")
    );
    assert_eq!(read(&target.root, "page").unwrap(), "reply");
    assert_eq!(read(&child, "home").unwrap(), "reply");
    let fresh = review().unwrap();
    let moved = child.with_file_name("removed");
    fs::rename(&child, &moved).unwrap();
    assert!(keep(&target).is_err());
    assert!(review().is_err());
    assert!(restore(&fresh.receipt, || panic!("missing checkout")).is_err());
    fs::rename(&moved, &child).unwrap();
    restore(&review().unwrap().receipt, || Ok(())).unwrap();
    assert_eq!(read(&target.root, "page").unwrap(), "one");
    assert_eq!(read(&child, "home").unwrap(), "welcome");
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&source, &["show", ":home"]), "staged");
    assert_eq!(read(&source, "home").unwrap(), "personal");
}
