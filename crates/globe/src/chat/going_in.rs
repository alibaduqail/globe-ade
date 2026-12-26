//! What goes into the project with a thread's work: every file by its name, and what
//! to look at twice.
use super::bring::names;
use crate::{
    index::names_a_secret,
    text_size,
    ui::{self, Shade},
};
use globe_core::{
    git::{Area, Change, Changes, Lines, Started},
    readable,
};
use gpui::{prelude::*, *};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const ROW: f32 = 20.;

#[derive(Clone, Debug, PartialEq)]
struct Listed {
    path: PathBuf,
    /// Where it was before, if it moved.
    from: Option<PathBuf>,
    what: &'static str,
    /// Nothing if several changes add up, because their lines can overlap.
    lines: Option<Lines>,
    /// Its name says that it usually holds passwords or keys.
    secret: bool,
}

/// The list of the question, worked out once.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct GoingIn {
    rows: Vec<Listed>,
    /// Without those that are only in an earlier commit.
    pub count: usize,
    warnings: Vec<String>,
    /// What there is to say about files that Git runs as programs.
    runs: Vec<String>,
    /// The project's own hooks, which start with this.
    hooks: Option<String>,
    /// Commits of others that come along.
    newer: usize,
}

/// Files with secrets that the thread's own commits have. Deleting one later leaves
/// it in the history.
fn committed(work: &Changes) -> Vec<&PathBuf> {
    let touched = work.touched.iter().filter(|_| !work.merged);
    touched.filter(|path| names_a_secret(path)).collect()
}

/// What to say before those commits go anywhere.
pub(crate) fn secrets_in_commits(work: &Changes) -> Option<String> {
    let files = committed(work);
    let (is, it) = match files.len() {
        0 => return None,
        1 => ("is", "it"),
        _ => ("are", "them"),
    };
    Some(format!(
        "{} {is} in this thread’s commits, and such files usually hold passwords or keys. Everyone who gets these commits can read {it}, also if a later one deletes {it}. Ask the agent to rewrite its commits without {it}, and change every password that was there.",
        names(files.into_iter())
    ))
}

/// Where Git is about to run what a file says.
#[derive(Clone, Copy)]
pub(crate) enum Starts {
    /// The file is on its way into the project.
    There,
    /// It is in the project's folder already, and this is a commit there.
    Here,
    /// Globe commits or pushes in a thread's copy. A hook of the project reads the file.
    Copy,
}

/// What to say before that happens.
pub(crate) fn starts(runs: &Started, place: Starts) -> Vec<String> {
    let hooks = match place {
        Starts::Copy => None,
        Starts::There | Starts::Here => a_hook(&runs.files, place),
    };
    let called = runs.called.iter();
    let called = called.filter(|file| hooks.is_none() || !runs.files.contains(*file));
    let called = called_by_a_hook(called, place);
    hooks.into_iter().chain(called).collect()
}

fn it(files: usize) -> &'static str {
    if files == 1 { "it" } else { "them" }
}

fn a_hook(files: &BTreeSet<PathBuf>, place: Starts) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let (named, it) = (names(files.iter()), it(files.len()));
    if let Starts::Here = place {
        return Some(format!(
            "Git runs files like {named} by itself in this project, also with this commit, and what is in {it} isn’t committed yet. Read {it} first."
        ));
    }
    // These are among the first things that Git starts with the new files.
    let now = [
        "post-merge",
        "post-checkout",
        "post-index-change",
        "reference-transaction",
    ];
    let now = files.iter().any(|file| {
        let name = file.file_stem().unwrap_or_default();
        now.iter().any(|hook| name == *hook)
    });
    let is = if files.len() == 1 {
        "it is"
    } else {
        "they are"
    };
    let when = match now {
        true => format!("At least one of them runs as soon as you add {it}"),
        false => format!("Once {is} in your project, that happens on your computer"),
    };
    Some(format!(
        "Git runs files like {named} by itself in this project, and this thread wrote {it}. {when}, so read {it} first."
    ))
}

fn called_by_a_hook<'a>(files: impl Iterator<Item = &'a PathBuf>, place: Starts) -> Option<String> {
    let files: Vec<_> = files.collect();
    let (says, it) = match files.len() {
        0 => return None,
        1 => ("says", "it"),
        _ => ("say", "them"),
    };
    let named = names(files.into_iter());
    Some(match place {
        Starts::Here => format!(
            "The hooks of this project do what {named} {says}, also with this commit, and what is in {it} isn’t committed yet. Read {it} first."
        ),
        Starts::There | Starts::Copy => format!(
            "The hooks of this project do what {named} {says}, and this thread wrote {it}. That happens on your computer, so read {it} first."
        ),
    })
}

/// The project's own hooks work on what the thread did, such as its tests.
fn own_hooks(runs: &Started) -> Option<String> {
    // Adding commits and merges. It doesn't push, and leaves the project on its branch.
    let others = ["pre-push", "post-checkout", "post-rewrite"];
    let hooks = runs.hooks.iter().map(String::as_str);
    let hooks: Vec<_> = hooks.filter(|hook| !others.contains(hook)).collect();
    let (last, others) = hooks.split_last()?;
    Some(match others {
        [] => format!("Adding this can start your project’s {last} hook."),
        _ => format!(
            "Adding this can start your project’s hooks: {} and {last}.",
            others.join(", ")
        ),
    })
}

impl GoingIn {
    pub fn of(work: &Changes) -> Self {
        let mut changes = BTreeMap::<&Path, Vec<&Change>>::new();
        for change in work.unmerged() {
            changes.entry(&change.path).or_default().push(change);
        }
        // A file that moved brings along what happened under its earlier name. The
        // oldest move comes first, so that several in a row add up. The areas go from
        // the newest to the oldest.
        for area in [Area::Staged, Area::Working] {
            for change in work.unmerged().filter(|change| change.area == area) {
                let Some(before) = change
                    .from
                    .as_deref()
                    .and_then(|from| changes.get_mut(from))
                else {
                    continue;
                };
                let older = |then: &&Change| then.area as u8 > area as u8;
                let (earlier, own) = before.iter().partition(|then| older(then));
                *before = own;
                let list = changes.entry(&change.path).or_default();
                list.extend::<Vec<_>>(earlier);
            }
        }
        changes.retain(|_, changes| !changes.is_empty());
        let committed = committed(work);
        let mut rows = Vec::new();
        for (path, changes) in changes {
            // The newest state comes first.
            let gone = changes[0].kind == 'D';
            let new = changes.iter().any(|c| matches!(c.kind, 'A' | '?'));
            if gone && new {
                // It came and went within the thread.
                continue;
            }
            // The name that the project knows.
            let from = changes.iter().rev().find_map(|change| change.from.clone());
            let from = from.filter(|_| !new);
            let lines = changes.iter().map(|change| change.lines);
            let edited = lines.flatten().any(|lines| lines.added + lines.removed > 0);
            let edited = edited || changes.iter().any(|change| change.kind == 'M');
            rows.push(Listed {
                path: path.to_owned(),
                what: match () {
                    () if gone => "Deleted",
                    () if new => "New",
                    // A new name must not hide new contents.
                    () if from.is_some() && edited => "Moved and edited",
                    () if from.is_some() => "Moved",
                    () => "Edited",
                },
                from,
                lines: changes[0].lines.filter(|_| changes.len() == 1),
                secret: !gone && names_a_secret(path),
            });
        }
        let count = rows.len();
        let mut warnings: Vec<String> = secrets_in_commits(work).into_iter().collect();
        let loose = rows
            .iter()
            .filter(|row| row.secret && !committed.contains(&&row.path));
        let (new, known): (Vec<_>, Vec<_>) = loose.partition(|row| row.what == "New");
        let paths = |rows: &[&Listed]| names(rows.iter().map(|row| &row.path));
        if !new.is_empty() {
            let (look, it) = if new.len() == 1 {
                ("looks", "it")
            } else {
                ("look", "them")
            };
            warnings.push(format!(
                "{} {look} like a place for passwords or keys. Git keeps {it} for good, for everyone who gets the project. To leave {it} out, name {it} in .gitignore or delete {it} in this thread’s copy.",
                paths(&new)
            ));
        }
        if !known.is_empty() {
            warnings.push(format!(
                "Look twice at {}. Such files usually hold passwords or keys, and Git keeps what changed there.",
                paths(&known)
            ));
        }
        for path in committed {
            if !rows.iter().any(|row| row.path == *path && row.secret) {
                rows.push(Listed {
                    path: path.clone(),
                    from: None,
                    what: "In a commit",
                    lines: None,
                    secret: true,
                });
            }
        }
        let rank = |row: &Listed| (!row.secret, row.what == "New");
        rows.sort_by_key(rank);
        Self {
            rows,
            count,
            warnings,
            runs: starts(&work.runs, Starts::There),
            hooks: own_hooks(&work.runs),
            newer: work.newer,
        }
    }

    /// Whether a key pressed out of habit must not be enough.
    pub fn warns(&self) -> bool {
        !self.warnings.is_empty() || !self.runs.is_empty()
    }

    /// The words under the list, each with its colour.
    pub fn notes(&self) -> Vec<(&'static str, String, Shade)> {
        let warnings = self.warnings.iter().cloned();
        let mut notes: Vec<_> = warnings
            .map(|text| ("bring-secrets", text, ui::WARNING))
            .collect();
        let runs = self.runs.iter().cloned();
        notes.extend(runs.map(|text| ("bring-runs", text, ui::WARNING)));
        let hooks = self.hooks.clone();
        notes.extend(hooks.map(|text| ("bring-hooks", text, ui::MUTED)));
        let newer = match self.newer {
            0 => return notes,
            1 => {
                "1 newer commit from origin comes along, because this thread has it already.".into()
            }
            n => format!(
                "{n} newer commits from origin come along, because this thread has them already."
            ),
        };
        notes.push(("bring-newer", newer, ui::MUTED));
        notes
    }

    /// The list in a box that scrolls, no higher than `most`.
    pub fn view(&self, most: Pixels, window: &Window, cx: &App) -> Div {
        // The chat around it has larger text, and the rem of the window doesn't know.
        let row = ui::pt(ROW).to_pixels(window.rem_size()) * text_size::scale(cx);
        // Whole rows only, because half of one doesn't look like the end of a list.
        let fits = ((most.max(row * 2.) / row) as usize).min(self.rows.len());
        let more = self.rows.len() - fits;
        let height = row * fits;
        let rows: std::rc::Rc<[Listed]> = self.rows.clone().into();
        let count = rows.len();
        let list = uniform_list("bring-files", count, move |range, _, _| {
            range.map(|i| rows[i].view()).collect()
        });
        div()
            .debug_selector(|| "bring-files".into())
            .flex_shrink_0()
            .p(px(8.))
            .rounded(px(8.))
            .bg(ui::SUNKEN)
            .text_size(ui::pt(12.))
            .line_height(ui::pt(ROW))
            .child(list.h(height).w_full())
            .children((more > 0).then(|| {
                let more = format!("{more} more below. Scroll to see them");
                div()
                    .debug_selector(|| "bring-more".into())
                    .text_color(ui::MUTED)
                    .child(more)
            }))
    }
}

impl Listed {
    fn view(&self) -> Stateful<Div> {
        let written = |path: &Path| readable::visible(&path.to_string_lossy()).into_owned();
        let path = match &self.from {
            Some(from) => format!("{} → {}", written(from), written(&self.path)),
            None => written(&self.path),
        };
        div()
            .id(SharedString::from(path.clone()))
            .role(Role::ListItem)
            .aria_label(format!("{}, {path}", self.what))
            .h(ui::pt(ROW))
            .flex()
            .gap(px(8.))
            .child(
                div()
                    .w(ui::pt(104.))
                    .flex_shrink_0()
                    .text_color(ui::MUTED)
                    .child(self.what),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    // The end of a path tells it from others.
                    .text_ellipsis_start()
                    .when(self.secret, |name| name.text_color(ui::WARNING))
                    .child(path),
            )
            .children(self.lines.map(|lines| {
                let count = |sign: &str, count: usize, ink: Shade| {
                    div().text_color(ink).child(format!("{sign}{count}"))
                };
                div()
                    .flex()
                    .flex_shrink_0()
                    .gap(px(6.))
                    .child(count("+", lines.added, ui::ADDED))
                    .child(count("−", lines.removed, ui::REMOVED))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{GoingIn, secrets_in_commits};
    use globe_core::git::{self, Changes, Stop, Target};
    use std::{fs, path::Path, process::Command};

    fn git(dir: &Path, args: &[&str]) {
        let done = Command::new("git").current_dir(dir).args(args).output();
        let done = done.unwrap();
        assert!(done.status.success(), "{args:?}: {done:?}");
    }

    fn thread(temp: &Path) -> Target {
        let temp = temp.canonicalize().unwrap();
        let project = temp.join("project");
        fs::create_dir(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["config", "user.name", "Mira"]);
        git(&project, &["config", "user.email", "mira@example.invalid"]);
        for name in ["page", "old", "moved"] {
            fs::write(project.join(name), format!("{name}\n")).unwrap();
        }
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "First"]);
        let root = temp.join("copy");
        let tree = git::create(&project, &root, "task", None, &Stop::default()).unwrap();
        Target {
            project,
            root,
            tree,
        }
    }

    /// A path, what becomes of it, and the lines it gains and loses.
    type Shown = (String, &'static str, Option<(usize, usize)>);

    fn rows(work: &Changes) -> Vec<Shown> {
        let rows = GoingIn::of(work).rows.into_iter();
        rows.map(|row| {
            let lines = row.lines.map(|lines| (lines.added, lines.removed));
            (row.path.display().to_string(), row.what, lines)
        })
        .collect()
    }

    #[test]
    fn every_file_is_there_once_with_what_becomes_of_it() {
        let temp = tempfile::tempdir().unwrap();
        let thread = thread(temp.path());
        let write = |name: &str, text: &str| fs::write(thread.root.join(name), text).unwrap();
        // Committed as new and edited since, so its lines can't be added up.
        write("twice", "one\ntwo\n");
        // Came and went, so the project never hears of it.
        write("brief", "x\n");
        git(&thread.root, &["mv", "moved", "elsewhere"]);
        git(&thread.root, &["add", "-A"]);
        git(&thread.root, &["commit", "-qm", "Work"]);
        write("twice", "one\ntwo\nthree\n");
        fs::remove_file(thread.root.join("brief")).unwrap();
        fs::remove_file(thread.root.join("old")).unwrap();
        write("page", "page\nmore\n");
        write("a.log", "a line of its own\n");
        write("zz.env", "TOKEN=1\n");
        let work = git::changes(&thread).unwrap();
        assert_eq!(
            rows(&work),
            [
                ("zz.env".into(), "New", Some((1, 0))),
                ("elsewhere".into(), "Moved", Some((0, 0))),
                ("old".into(), "Deleted", Some((0, 1))),
                ("page".into(), "Edited", Some((1, 0))),
                ("a.log".into(), "New", Some((1, 0))),
                ("twice".into(), "New", None),
            ]
        );
        let going_in = GoingIn::of(&work);
        assert_eq!(going_in.count, 6);
        assert!(going_in.warns());
        assert!(going_in.warnings[0].starts_with("zz.env looks like"));
        assert_eq!(secrets_in_commits(&work), None);
    }

    /// The hook is the user's, and what it starts isn't.
    #[test]
    fn a_hook_of_the_project_is_said_and_what_it_starts_warns() {
        let temp = tempfile::tempdir().unwrap();
        let thread = thread(temp.path());
        fs::write(thread.root.join("page"), "more\n").unwrap();
        let said = || {
            let work = git::changes(&thread).unwrap();
            let going_in = GoingIn::of(&work);
            let notes = going_in.notes().into_iter().map(|note| note.1);
            (going_in.warns(), notes.collect::<Vec<_>>())
        };
        assert_eq!(said(), (false, vec![]));
        let hooks = thread.project.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        for hook in ["pre-commit", "post-merge", "pre-push"] {
            globe_testing::script(&hooks.join(hook), "#!/bin/sh\nnpm test\n");
        }
        let hooks = "Adding this can start your project’s hooks: post-merge and pre-commit.";
        assert_eq!(said(), (false, vec![hooks.into()]));
        fs::write(thread.root.join("package.json"), "{}\n").unwrap();
        let (warns, notes) = said();
        assert!(warns);
        assert!(notes[0].contains("do what package.json says"), "{notes:?}");
        assert_eq!(notes[1], hooks);
    }

    /// The project knows none of the names in between.
    #[test]
    fn a_file_that_moved_twice_is_listed_under_its_last_name() {
        let temp = tempfile::tempdir().unwrap();
        let thread = thread(temp.path());
        let root = &thread.root;
        fs::write(root.join("draft"), "of the thread\n").unwrap();
        git(root, &["mv", "moved", "second"]);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "Work"]);
        git(root, &["mv", "draft", "final"]);
        git(root, &["mv", "second", "third"]);
        // Not the file that had this name before.
        fs::write(root.join("second"), "something else\n").unwrap();
        let work = git::changes(&thread).unwrap();
        assert_eq!(
            rows(&work),
            [
                ("third".into(), "Moved", None),
                ("final".into(), "New", None),
                ("second".into(), "New", Some((1, 0))),
            ]
        );
        let third = &GoingIn::of(&work).rows[0];
        assert_eq!(third.from.as_deref(), Some(Path::new("moved")));
    }

    /// A merge brings every commit along, and Git shows what each one had.
    #[test]
    fn a_secret_that_was_committed_and_deleted_is_still_named() {
        let temp = tempfile::tempdir().unwrap();
        let thread = thread(temp.path());
        let key = thread.root.join(".env");
        fs::write(&key, "TOKEN=1\n").unwrap();
        git(&thread.root, &["add", "-A"]);
        git(&thread.root, &["commit", "-qm", "Work"]);
        let named = |committed_away: bool| {
            let work = git::changes(&thread).unwrap();
            let going_in = GoingIn::of(&work);
            assert!(going_in.warnings[0].contains("rewrite its commits"));
            assert_eq!(rows(&work)[0].1, "In a commit", "{committed_away}");
            assert!(secrets_in_commits(&work).is_some());
        };
        fs::remove_file(&key).unwrap();
        named(false);
        git(&thread.root, &["commit", "-qam", "Take it out"]);
        named(true);
    }

    #[test]
    fn commits_that_the_thread_took_in_from_origin_are_said() {
        let temp = tempfile::tempdir().unwrap();
        let thread = thread(temp.path());
        let origin = temp.path().join("origin");
        let (project, root) = (&thread.project, &thread.root);
        git(
            project,
            &["clone", "-q", "--bare", ".", origin.to_str().unwrap()],
        );
        git(
            project,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        let other = temp.path().join("other");
        git(
            temp.path(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        git(&other, &["config", "user.name", "Sam"]);
        git(&other, &["config", "user.email", "sam@example.invalid"]);
        fs::write(other.join("upstream"), "x\n").unwrap();
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-qm", "Upstream"]);
        git(&other, &["push", "-q", "origin", "main"]);
        git(root, &["fetch", "-q", "origin"]);
        git(root, &["merge", "-q", "origin/main"]);
        fs::write(root.join("mine"), "x\n").unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "Mine"]);
        let work = git::changes(&thread).unwrap();
        assert_eq!(rows(&work).len(), 1);
        let notes = GoingIn::of(&work).notes();
        assert!(
            notes[0].1.starts_with("1 newer commit from origin"),
            "{notes:?}"
        );
    }
}
