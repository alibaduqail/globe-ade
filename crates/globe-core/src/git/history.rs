use super::{
    Change, Stop, Workspace,
    changes::{committed_files, local_git},
    command::{git_with, lines},
    keep::PATIENCE,
};
use std::{ffi::OsStr, path::Path, sync::Arc};

/// A choice in one checkout's history. Only the object IDs go back to Git.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    root: Arc<Path>,
    oid: String,
    first_parent: Option<String>,
    merge: bool,
    subject: String,
    author: String,
}

impl HistoryEntry {
    pub fn oid(&self) -> &str {
        &self.oid
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn author(&self) -> &str {
        &self.author
    }

    pub fn is_merge(&self) -> bool {
        self.merge
    }
}

const INVALID: &str = "Git returned an invalid commit history.";

fn object_id(value: &str) -> Result<&str, String> {
    if matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(value)
    } else {
        Err(INVALID.into())
    }
}

fn label(value: &str, limit: usize) -> String {
    let prefix = &value[..value.floor_char_boundary(1024)];
    let cleaned = lines(prefix.as_bytes()).join(" ");
    let text = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = text.chars();
    let mut shown: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() || prefix.len() < value.len() {
        shown.push('…');
    }
    shown
}

/// The newest 100 commits reachable from the checkout's current HEAD.
pub fn recent_commits(place: &Workspace, stop: &Stop) -> Result<Vec<HistoryEntry>, String> {
    if stop.stopped() {
        return Err("Stopped.".into());
    }
    let checked = place.place()?;
    let Ok(head) = checked.head() else {
        return Ok(Vec::new());
    };
    let args = [
        "log",
        "--max-count=100",
        "--topo-order",
        "--no-patch",
        "--no-decorate",
        "--no-show-signature",
        "--no-notes",
        "--no-color",
        "--encoding=UTF-8",
        "-z",
        "--format=%H%x00%P%x00%an%x00%s",
        "--end-of-options",
        object_id(&head)?,
        "--",
    ];
    let output = local_git(&checked.root, &args.map(OsStr::new), stop)?;
    let root: Arc<Path> = checked.root.into();
    let text = String::from_utf8_lossy(&output);
    let mut fields = text.split_terminator('\0');
    let mut entries = Vec::new();
    while let Some(oid) = fields.next() {
        let oid = object_id(oid)?;
        if oid.len() != head.len() || entries.len() == 100 {
            return Err(INVALID.into());
        }
        let parents = fields.next().ok_or(INVALID)?;
        let parents = parents
            .split_ascii_whitespace()
            .map(object_id)
            .collect::<Result<Vec<_>, _>>()?;
        if parents.iter().any(|parent| parent.len() != oid.len()) {
            return Err(INVALID.into());
        }
        let author = label(fields.next().ok_or(INVALID)?, 80);
        let subject = label(fields.next().ok_or(INVALID)?, 200);
        entries.push(HistoryEntry {
            root: root.clone(),
            oid: oid.to_owned(),
            first_parent: parents.first().map(|&parent| parent.to_owned()),
            merge: parents.len() > 1,
            subject: if subject.is_empty() {
                "(no subject)".into()
            } else {
                subject
            },
            author,
        });
    }
    if entries.first().map(HistoryEntry::oid) != Some(head.as_str()) {
        return Err(INVALID.into());
    }
    Ok(entries)
}

/// A merge shows what it brought to its first parent.
pub fn commit_changes(
    place: &Workspace,
    entry: &HistoryEntry,
    stop: &Stop,
) -> Result<Vec<Change>, String> {
    if stop.stopped() {
        return Err("Stopped.".into());
    }
    let root = place.place()?.root;
    if root != entry.root.as_ref() {
        return Err("This commit belongs to another checkout.".into());
    }
    let empty;
    let from = match entry.first_parent.as_deref() {
        Some(parent) => parent,
        None => {
            // Git log hides parents at a shallow boundary. Only a true root
            // can be compared with the empty tree.
            let args = ["cat-file", "commit", entry.oid()].map(OsStr::new);
            let commit = local_git(&root, &args, stop)?;
            let mut headers = commit
                .split(|&b| b == b'\n')
                .take_while(|line| !line.is_empty());
            if headers.any(|line| line.starts_with(b"parent ")) {
                return Err("This checkout lacks the parent of this commit.".into());
            }
            let hash = ["hash-object", "-t", "tree", "--stdin"].map(OsStr::new);
            empty = git_with(&root, &hash, None, stop, PATIENCE)?;
            object_id(std::str::from_utf8(&empty).map_err(|_| INVALID)?.trim_end())?
        }
    };
    committed_files(&root, from, entry.oid(), stop)
}

#[cfg(test)]
mod tests {
    use crate::git::{
        Area, Lines, Stop, Target, Workspace, command::text, commit_changes, create, diff,
        project::tests::run, recent_commits,
    };
    use std::{ffi::OsStr, fs, path::Path};

    fn init(root: &Path, format: &str) {
        run(
            root,
            &["init", "-b", "main", &format!("--object-format={format}")],
        );
        for (key, value) in [
            ("user.name", "Mira"),
            ("user.email", "mira@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "/dev/null"),
        ] {
            run(root, &["config", key, value]);
        }
    }

    fn head(root: &Path) -> String {
        text(root, &["rev-parse", "HEAD"].map(OsStr::new)).unwrap()
    }

    #[test]
    fn the_first_commit_uses_the_checkouts_empty_tree_and_literal_paths() {
        for (format, size) in [("sha1", 40), ("sha256", 64)] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            init(root, format);
            let place = Workspace::Project(root.to_owned());
            let stop = Stop::default();
            assert!(recent_commits(&place, &stop).unwrap().is_empty());
            let name = ":(exclude)*\tfile\nname";
            fs::write(root.join(name), "first\n").unwrap();
            fs::write(root.join("binary"), b"\0binary").unwrap();
            run(root, &["add", "."]);
            run(
                root,
                &["commit", "-m", "--all\t\u{202e}\x1b[32mfirst\x1b[0m"],
            );
            run(root, &["config", "diff.external", "false"]);
            run(root, &["config", "diff.test.textconv", "false"]);
            fs::write(root.join(".gitattributes"), "* diff=test\n").unwrap();
            let entries = recent_commits(&place, &stop).unwrap();
            let entry = &entries[0];
            assert_eq!(entry.oid(), head(root));
            assert_eq!(entry.oid().len(), size);
            assert_eq!(entry.author(), "Mira");
            assert_eq!(entry.subject(), "--all first");
            assert!(!entry.is_merge());
            let files = commit_changes(&place, entry, &stop).unwrap();
            assert_eq!(files.len(), 2);
            let file = &files[0];
            assert_eq!(file.path, Path::new(name));
            assert_eq!((file.kind, file.area), ('A', Area::Committed));
            assert_eq!(
                file.lines,
                Some(Lines {
                    added: 1,
                    removed: 0
                })
            );
            assert!(
                diff(&place, file)
                    .unwrap()
                    .patch
                    .unwrap()
                    .contains("\n+first\n")
            );
            assert_eq!(files[1].lines, None);
            assert!(diff(&place, &files[1]).unwrap().patch.is_err());
        }
    }

    #[test]
    fn a_merge_lists_its_side_branch_and_compares_against_the_first_parent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        init(root, "sha1");
        fs::write(root.join("before"), "same\n").unwrap();
        run(root, &["add", "."]);
        run(root, &["commit", "-m", "Root"]);
        run(root, &["switch", "-c", "side"]);
        run(root, &["mv", "before", "after"]);
        run(root, &["commit", "-m", "Rename"]);
        run(root, &["switch", "main"]);
        fs::write(root.join("mine"), "main\n").unwrap();
        run(root, &["add", "."]);
        run(root, &["commit", "-m", "Main"]);
        run(root, &["merge", "--no-ff", "-m", "Merge", "side"]);
        let stop = Stop::default();
        let place = Workspace::Project(root.to_owned());
        let entries = recent_commits(&place, &stop).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].oid(), head(root));
        assert!(entries[0].is_merge());
        assert!(entries.iter().any(|entry| entry.subject() == "Rename"));
        assert_eq!(entries[3].subject(), "Root");
        let files = commit_changes(&place, &entries[0], &stop).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].from.as_deref(), Some(Path::new("before")));
        assert_eq!(files[0].path, Path::new("after"));
        assert!(
            diff(&place, &files[0])
                .unwrap()
                .patch
                .unwrap()
                .contains("rename to after")
        );
    }

    #[test]
    fn a_selection_stays_on_its_commit_and_in_its_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        init(&project, "sha1");
        fs::write(project.join("file"), "first\n").unwrap();
        run(&project, &["add", "."]);
        run(&project, &["commit", "-m", "Root"]);
        let stop = Stop::default();
        let root = temp.path().join("copy");
        let tree = create(&project, &root, "side", None, &stop).unwrap();
        let mut target = Target {
            project,
            root,
            tree,
        };
        let copy = Workspace::from(&target);
        let root = &target.root;
        let file = root.join("file");
        fs::write(&file, "second\n").unwrap();
        run(root, &["commit", "-am", "Selected"]);
        let entries = recent_commits(&copy, &stop).unwrap();
        let selected = &entries[0];
        fs::write(&file, "later\n").unwrap();
        run(root, &["commit", "-am", "Later"]);
        let files = commit_changes(&copy, selected, &stop).unwrap();
        run(root, &["replace", selected.oid(), "HEAD"]);
        fs::write(&file, "staged\n").unwrap();
        run(root, &["add", "file"]);
        fs::write(&file, "working\n").unwrap();
        let state = || {
            (
                head(root),
                text(root, &["show", ":file"].map(OsStr::new)).unwrap(),
                fs::read(&file).unwrap(),
            )
        };
        let before = state();
        assert_eq!(files, commit_changes(&copy, selected, &stop).unwrap());
        let patch = diff(&copy, &files[0]).unwrap().patch.unwrap();
        assert!(patch.contains("\n-first\n+second\n"), "{patch}");
        assert_eq!(state(), before);
        let original = Workspace::Project(target.project.clone());
        assert!(commit_changes(&original, selected, &stop).is_err());
        assert!(diff(&original, &files[0]).is_err());
        target.root = target.project.clone();
        let stale = Workspace::from(&target);
        assert!(recent_commits(&stale, &stop).is_err());
        assert!(commit_changes(&stale, selected, &stop).is_err());
    }

    #[test]
    fn history_stops_at_a_hundred_and_shallow_boundaries_are_not_roots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        init(root, "sha1");
        for number in 0..=100 {
            run(
                root,
                &["commit", "--allow-empty", "-m", &number.to_string()],
            );
        }
        let place = Workspace::Project(root.to_owned());
        let stop = Stop::default();
        let entries = recent_commits(&place, &stop).unwrap();
        assert_eq!(entries.len(), 100);
        assert_eq!(entries[0].subject(), "100");
        assert_eq!(entries[99].subject(), "1");
        fs::write(root.join(".git/shallow"), format!("{}\n", head(root))).unwrap();
        let shallow = recent_commits(&place, &stop).unwrap();
        assert_eq!(shallow.len(), 1);
        assert!(commit_changes(&place, &shallow[0], &stop).is_err());
        stop.now();
        assert!(recent_commits(&place, &stop).is_err());
        assert!(commit_changes(&place, &entries[0], &stop).is_err());
    }
}
