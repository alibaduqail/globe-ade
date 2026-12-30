//! What a chat says about the folders around it: what a new thread's copy will
//! lack, and what a thread did that the project doesn't have yet, with one way to
//! bring that in. Git answers in the background, never while drawing.
use super::{
    Chat, Tool,
    again::{ReviewNext, SettleOthers},
    going_in::GoingIn,
};
use crate::{
    open,
    press::{Fixed, Serial},
    ui::{self, Button, button},
};
use globe_core::{
    git::{
        self, Changes, Merged, Outside, Standing, Stop,
        github::{Checks, PullRequest, Stage},
    },
    instructions,
    readable::visible,
};
use globe_engine::thread::{Action, Thread};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{borrow::Cow, collections::BTreeSet, path::PathBuf, sync::Arc, time::Duration};

#[derive(Default)]
pub(super) struct Folders {
    /// The project's own folder, for a thread that will start from it.
    standing: Option<Standing>,
    /// The files in which the project instructs agents.
    pub(super) instructions: Vec<&'static str>,
    /// Whether the project is on GitHub, once that is known.
    github: Option<bool>,
    /// What the thread's copy has and the project doesn't.
    work: Option<Arc<Changes>>,
    /// How many files of that the project lacks. A merge on GitHub can bring them
    /// there without a commit of the thread.
    outside: Option<Outside>,
    /// What the user said about the work when it went in last.
    said: Option<String>,
    /// The threads whose work a new one starts without, and how many files.
    left: Vec<(String, usize)>,
    looking: Option<Task<()>>,
    /// Works out the question. Apart from the above, which news can start again.
    asking: Option<Task<()>>,
    was_busy: bool,
    /// How many turns there were at the last step.
    turns: usize,
    step: Step,
    /// Counts the steps, so that a click can't land on the button of the next one.
    revision: usize,
}

#[derive(Default)]
enum Step {
    #[default]
    Idle,
    Asking(Question),
    Working(Stop),
    /// The project goes back to how it was before.
    Undoing,
    Done(Added),
    /// Why it wasn't added, or taken back. Then there is another try.
    Failed(String, Option<Added>),
}

/// What has just come into the project.
struct Added {
    files: usize,
    /// One of them that a browser can show.
    page: Option<PathBuf>,
    /// Nothing if the project went on from there at once.
    merged: Option<Merged>,
    /// What changed meanwhile, mostly by a hook. It stays in the copy.
    left: Vec<PathBuf>,
}

struct Question {
    work: Arc<Changes>,
    going_in: GoingIn,
    message: Entity<InputState>,
    /// Why it can't be done now.
    refused: Option<String>,
}

fn files(work: &Changes) -> BTreeSet<&PathBuf> {
    work.unmerged().map(|file| &file.path).collect()
}

/// Whether the project and the thread changed the same lines, as Git's merge says.
fn conflicts(why: &str) -> bool {
    why.contains(" and this thread conflict in ")
}

/// Whether the project went back behind the commit that the thread started at.
fn started_from_what_is_gone(why: &str) -> bool {
    why.contains(" no longer has the commit this thread started at")
}

/// "Fix the login (2)" without the number that Globe gave it.
fn without_number(title: &str) -> &str {
    let number = |rest: &str| rest.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty();
    let base = title
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once(" ("));
    match base {
        Some((base, rest)) if number(rest) => base,
        _ => title,
    }
}

/// The page that a change is best looked at with: the one that a server would
/// show for the folder nearest to the top, or else the first.
fn page(work: &Changes) -> Option<PathBuf> {
    let pages = files(work).into_iter().filter(|path| {
        let gone = |file: &&git::Change| file.kind == 'D' && file.path == **path;
        open::kind(path) == Some(open::Kind::Page) && !work.files.iter().any(|f| gone(&f))
    });
    let main = |path: &PathBuf| path.file_stem().is_some_and(|name| name == "index");
    let page = pages.min_by_key(|path| (!main(path), path.components().count()));
    page.cloned()
}

fn count(files: usize) -> String {
    match files {
        1 => "1 file".into(),
        _ => format!("{files} files"),
    }
}

pub(super) fn names<'a>(files: impl ExactSizeIterator<Item = &'a PathBuf>) -> String {
    let more = files.len().saturating_sub(3);
    let mut names: Vec<_> = files.take(3).map(|f| f.display().to_string()).collect();
    if more > 0 {
        names.push(format!("{more} more"));
    }
    names.join(", ")
}

fn note(id: &'static str, text: String, color: ui::Shade) -> Stateful<Div> {
    ui::said(id, Role::Label, &text)
        .debug_selector(move || id.into())
        .max_w(ui::pt(620.))
        .text_size(ui::pt(13.))
        .line_height(ui::pt(19.))
        .text_color(color)
        .child(text)
}

impl Chat {
    /// Reads what the page is about to say. The old answer shows until then.
    pub(super) fn look_at_folders(&mut self, cx: &mut Context<Self>) {
        let (project, fresh, target) = self.thread.read(|thread| {
            let record = thread.record();
            let fresh = record.unsent() && thread.can_branch();
            (record.project.clone(), fresh, thread.target())
        });
        if self.thread.busy() {
            return;
        }
        let repository = self.thread.repository();
        let place = project.clone();
        if fresh && repository {
            let _ = self.thread.desk(Action::CountOutside);
        }
        let added = match &self.folders.step {
            Step::Done(added) => added.merged.clone(),
            _ => None,
        };
        self.folders.looking = Some(cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async move {
                let over = added.is_some_and(|added| !added.is_last());
                let standing = (target.is_none() && repository).then(|| git::standing(&project));
                let instructions = instructions::files(&project);
                let github = repository && git::github::hosts(&project);
                let work = target.filter(|_| !fresh).and_then(|target| {
                    let work = git::changes(&target).ok()?;
                    let outside = git::outside(&target, &work).ok();
                    Some((work, outside))
                });
                (standing, instructions, work, github, over)
            });
            let left = |chat: &mut Self, cx: &mut Context<Self>| {
                let id = chat.thread.id();
                let left = match fresh && repository {
                    true => chat.thread.engine().left_outside(&place, id),
                    false => Vec::new(),
                };
                if chat.folders.left != left {
                    chat.folders.left = left;
                    cx.notify();
                }
                chat.folders.left.is_empty()
            };
            let none = this.update(cx, left).unwrap_or(true);
            let (standing, instructions, work, github, over) = found.await;
            let _ = this.update(cx, |chat, cx| {
                if over && let Step::Done(added) = &mut chat.folders.step {
                    added.merged = None;
                    cx.notify();
                }
                // A folder that Git can't read says so once it is used.
                let standing = standing.and_then(Result::ok);
                let (work, outside) = work.unzip();
                let (work, outside) = (work.map(Arc::new), outside.flatten());
                if let Some(outside) = outside {
                    let _ = chat.thread.desk(Action::NoteOutside(outside.files));
                    chat.follow_quiet(cx);
                }
                let folders = &mut chat.folders;
                if folders.standing != standing
                    || folders.instructions != instructions
                    || folders.work != work
                    || folders.outside != outside
                    || folders.github != Some(github)
                {
                    folders.standing = standing;
                    folders.instructions = instructions;
                    folders.work = work;
                    folders.outside = outside;
                    folders.github = Some(github);
                    cx.notify();
                }
            });
            // Those counts may be old, and new ones take a moment.
            for _ in 0..if none { 0 } else { 4 } {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, left).unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    /// Whether a button for GitHub leads anywhere. A project without Git leads to
    /// the account, and one that is hosted elsewhere to nothing.
    pub(super) fn github_can_help(&self) -> bool {
        !self.supports_github() || self.folders.github != Some(false)
    }

    /// The branch that a new thread starts from, unless another one is chosen.
    pub(super) fn base_now(&self) -> Option<&str> {
        self.folders.standing.as_ref()?.branch.as_deref()
    }

    /// A reply can change files, so its end is when to look.
    pub(super) fn follow_reply(&mut self, cx: &mut Context<Self>) {
        let busy = self.thread.busy();
        if busy != std::mem::replace(&mut self.folders.was_busy, busy) && !busy {
            // A look at the folder, as before Changes or a terminal opens, is no reply.
            // The way back from what was just added stays.
            let replied = self.turns_now() != self.folders.turns;
            let asks = matches!(self.folders.step, Step::Asking(_));
            if !self.bringing() && (replied || asks) {
                self.set_step(Step::Idle, cx);
                self.folders.said = None;
            }
            self.look_at_folders(cx);
        } else if !busy
            && !self.bringing()
            && let Some(known) = self.folders.outside
            && known.files != self.thread.read(Thread::outside)
        {
            // The engine looked after something changed outside of Globe.
            self.look_at_folders(cx);
        }
    }

    /// Whether the thread's work is on its way into the project, so that no
    /// prompt may change it.
    pub(super) fn bringing(&self) -> bool {
        matches!(self.folders.step, Step::Working(_) | Step::Undoing)
    }

    fn turns_now(&self) -> usize {
        self.thread.read(|t| t.record().session.turns().len())
    }

    fn set_step(&mut self, step: Step, cx: &mut Context<Self>) {
        self.folders.turns = self.turns_now();
        self.folders.step = step;
        self.folders.revision += 1;
        self.hold();
        cx.notify();
    }

    /// What will happen to the user's files, for a thread without a prompt.
    pub(super) fn folder_notes(&self, scratch: bool) -> Vec<Stateful<Div>> {
        let (copy, awaits_commit, project) = self.thread.read(|thread| {
            let copy = thread.record().worktree().is_some()
                || (thread.repository() && thread.can_branch());
            let project = thread.record().project.clone();
            (copy, Thread::awaits_commit(thread), project)
        });
        let directly =
            "The agent changes the files in this folder directly. Globe can’t undo that.";
        let begun = self.begun_from().filter(|_| copy);
        let mut notes = vec![note(
            "folder-note",
            if let Some(title) = begun {
                format!(
                    "This starts where “{title}” started, without what it changed. The agent works on a copy of its own."
                )
            } else if copy {
                "The agent works on a copy of this project. Bring its changes back when you like them.".into()
            } else if awaits_commit {
                format!(
                    "{directly} After the first Git commit you can start a thread in a new worktree."
                )
            } else if scratch {
                format!(
                    "The agent works in a folder that Globe made for you. Changes here can’t be undone by Globe. {}",
                    ui::path(&project)
                )
            } else {
                directly.into()
            },
            ui::MUTED,
        )];
        if let Some(standing) = self.folders.standing.as_ref().filter(|_| copy)
            && !standing.uncommitted.is_empty()
        {
            let files = &standing.uncommitted;
            notes.push(note(
                "left-behind",
                format!(
                    "Your edits in {} aren’t in the copy, because Git has no commit of them yet: {}",
                    count(files.len()),
                    names(files.iter())
                ),
                ui::WARNING,
            ));
        }
        let left = &self.folders.left;
        if let Some((title, files)) = left.first().filter(|_| copy) {
            let others = match left.len() - 1 {
                0 => String::new(),
                1 => " One more thread has such work.".into(),
                n => format!(" {n} more threads have such work."),
            };
            notes.push(note(
                "left-outside",
                format!(
                    "This thread starts without the {} that “{title}” changed, because your project doesn’t have {} yet.{others}",
                    count(*files),
                    if *files == 1 { "it" } else { "them" }
                ),
                ui::MUTED,
            ));
        }
        if !copy
            && let Some(other) = self
                .thread
                .engine()
                .also_working_in(&project, self.thread.id())
        {
            notes.push(note(
                "shared-folder",
                format!("“{other}” is working in this folder now. Two agents can overwrite each other’s changes, so it is safer to wait."),
                ui::WARNING,
            ));
        }
        if let Some(text) = self.instructions_note() {
            notes.push(note("instructions-note", text, ui::MUTED));
        }
        notes
    }

    /// The thread that this one was begun from.
    pub(crate) fn parent_id(&self) -> Option<String> {
        let parent = |thread: &Thread| Some(thread.record().parent()?.thread.clone());
        self.thread.read(parent)
    }

    /// Its title, if it is still there.
    pub(crate) fn begun_from(&self) -> Option<String> {
        let parent = self.thread.engine().thread(&self.parent_id()?)?;
        Some(parent.read(|thread| thread.record().heading().into_owned()))
    }

    /// Whether the bar offers to add the thread's work.
    pub(crate) fn can_bring(&self) -> bool {
        let missing = self.folders.outside;
        // After one that failed, the reason is in view, and the way to another try.
        matches!(self.folders.step, Step::Idle | Step::Failed(_, None))
            && !self.thread.busy()
            // There it goes on, and adding would bring it in a second time.
            && self.pull().is_none()
            && missing.is_some_and(|missing| missing.files > 0 && !missing.taken_out)
    }

    pub(crate) fn ask_to_bring(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(work), Some(target)) = (&self.folders.work, self.thread.read(Thread::target))
        else {
            return;
        };
        let work = work.clone();
        // From the command bar, the chat can be behind Changes or a tool.
        self.show_conversation();
        self.folders.asking = Some(cx.spawn_in(window, async move |this, cx| {
            let (work, refused, going_in) = cx
                .background_spawn(async move {
                    // What the question counts is what comes along.
                    let work = git::changes(&target).map_or(work, Arc::new);
                    let refused = match git::standing(&target.project) {
                        Ok(standing) => standing.refuses(&target, &work),
                        Err(why) => Some(why),
                    };
                    let going_in = GoingIn::of(&work);
                    (work, refused, going_in)
                })
                .await;
            let _ = this.update_in(cx, |chat, window, cx| {
                if chat.thread.busy() {
                    return;
                }
                let title = || {
                    chat.thread.read(|t| {
                        let record = t.record();
                        match record.parent() {
                            // The number tells tries apart, and only one of them goes in.
                            Some(_) => without_number(&record.heading()).to_owned(),
                            None => record.heading().into_owned(),
                        }
                    })
                };
                let title = chat.folders.said.clone().unwrap_or_else(title);
                let message = cx.new(|cx| InputState::new(window, cx).default_value(title));
                cx.subscribe_in(&message, window, |chat, _, event: &InputEvent, w, cx| {
                    match event {
                        // A key pressed out of habit must not put a password into Git, or run a
                        // script that nobody read.
                        InputEvent::PressEnter { .. } if !chat.asks_for_a_look() => {
                            chat.bring(w, cx)
                        }
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    }
                })
                .detach();
                if refused.is_none() {
                    message.update(cx, |input, cx| input.select_all(window, cx));
                    message.focus_handle(cx).focus(window, cx);
                }
                chat.folders.work = Some(work.clone());
                chat.set_step(
                    Step::Asking(Question {
                        going_in,
                        work,
                        message,
                        refused,
                    }),
                    cx,
                );
            });
        }));
    }

    fn asks_for_a_look(&self) -> bool {
        let Step::Asking(question) = &self.folders.step else {
            return false;
        };
        question.going_in.warns()
    }

    fn bring(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Step::Asking(question), Some(target)) =
            (&self.folders.step, self.thread.read(Thread::target))
        else {
            return;
        };
        let message = question.message.read(cx).value().trim().to_owned();
        if question.refused.is_some() || message.is_empty() || self.thread.busy() {
            return;
        }
        let work = question.work.clone();
        self.folders.said = Some(message.clone());
        let (count, page) = (files(&work).len(), page(&work));
        let stop = Stop::default();
        self.set_step(Step::Working(stop.clone()), cx);
        self.focus(window, cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { git::bring_home(&target, &work, &message, &stop) })
                .await;
            let _ = this.update(cx, |chat, cx| {
                // Other threads can have the same work.
                let _ = chat.thread.desk(Action::CountOutside);
                let step = match result {
                    Ok(git::Brought { merged, left }) => Step::Done(Added {
                        files: count,
                        page,
                        merged,
                        left,
                    }),
                    Err(why) => Step::Failed(why, None),
                };
                chat.set_step(step, cx);
                chat.look_at_folders(cx);
            });
        })
        .detach();
    }

    /// Puts the project back to how it was before the work came in.
    fn undo_adding(&mut self, cx: &mut Context<Self>) {
        let added = match std::mem::take(&mut self.folders.step) {
            Step::Done(added) | Step::Failed(_, Some(added)) => added,
            step => {
                self.folders.step = step;
                return;
            }
        };
        let Some(merged) = added.merged.clone() else {
            return;
        };
        let stop = Stop::default();
        self.set_step(Step::Undoing, cx);
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { git::take_back(&merged, &stop) });
            let result = result.await;
            let _ = this.update(cx, |chat, cx| {
                let _ = chat.thread.desk(Action::CountOutside);
                let step = match result {
                    Ok(()) => Step::Idle,
                    Err(why) => Step::Failed(why, Some(added)),
                };
                chat.set_step(step, cx);
                chat.look_at_folders(cx);
            });
        })
        .detach();
    }

    /// Whether **Undo** shows after the thread's work was added.
    pub(super) fn can_undo_adding(&self) -> bool {
        matches!(&self.folders.step, Step::Done(added) if added.merged.is_some())
    }

    /// The branch of the project that the thread's work goes to.
    fn base(&self) -> String {
        self.thread.read(|thread| {
            let tree = thread.record().worktree();
            tree.and_then(|tree| tree.base.clone()).unwrap_or_default()
        })
    }

    /// Writes a request, and leaves it to the user to send it.
    fn ask_to(&mut self, request: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_step(Step::Idle, cx);
        self.quote(&request, window, cx);
    }

    /// What the agent can do when the work couldn't be added, and what to ask it.
    fn way_on(&self, why: &str) -> Option<(&'static str, String)> {
        let base = self.base();
        if conflicts(why) {
            Some((
                "Ask the agent to resolve it",
                format!(
                    "Merge {base} into this branch and resolve the conflicts. Keep what both sides were meant to do, and tell me what you chose."
                ),
            ))
        } else if started_from_what_is_gone(why) {
            Some((
                "Ask the agent to move it",
                format!(
                    "{base} no longer has the commit that this branch started at. Rebase only this branch’s own commits onto {base}, and tell me if they needed something that is gone."
                ),
            ))
        } else {
            None
        }
    }

    /// The project had this work and doesn't want it any more, as after a revert.
    fn taken_out(&self, bar: Div, serial: Serial, cx: &mut Context<Self>) -> Div {
        let base = self.base();
        let says = format!(
            "{base} had this thread’s work, and it was taken out again. Git counts it as merged, so adding it once more would bring nothing."
        );
        bar.child(div().flex_1().min_w(ui::pt(200.)).child(says)).child(
            button("bring-back", "Ask the agent to bring it back")
                .small()
                .acts_on(serial)
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.ask_to(format!("{base} had the work of this branch, and it was reverted there. Merge {base} into this branch, then revert that revert here with a new commit, so that the work can be added again. Tell me if something doesn’t fit any more."), w, cx);
                })),
        )
    }

    /// Shows a page of the thread's copy in the browser.
    fn open_page(&mut self, page: PathBuf, cx: &mut Context<Self>) {
        let Some(target) = self.thread.read(Thread::target) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let checked = cx.background_spawn(async move { open::check(&target.root, &page) });
            let checked = checked.await;
            let _ = this.update(cx, |chat, cx| {
                if let Err(error) = checked.and_then(|task| open::start(task, cx)) {
                    let _ = chat.thread.desk(Action::Report(error));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn drop_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_step(Step::Idle, cx);
        self.focus(window, cx);
    }

    /// The next step for a thread that changed files in its copy.
    pub(super) fn bring_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        if self.thread.busy() {
            return None;
        }
        let serial = Serial(self.folders.revision);
        let bar = div()
            .debug_selector(|| "bring-bar".into())
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(8.))
            .rounded(px(12.))
            .border_1()
            .border_color(ui::BORDER)
            .text_size(ui::pt(13.));
        // Larger text puts the buttons on a line of their own.
        let says = |text: String| {
            // What came of a press, such as "Added 2 files", is read out by itself.
            let said = ui::said("bring-says", Role::Status, &text);
            said.flex_1().min_w(ui::pt(200.)).child(text)
        };
        let close = |label: &'static str| {
            button("bring-close", label)
                .small()
                .quiet()
                .acts_on(serial)
                .on_click(cx.listener(|this, _, w, cx| this.drop_question(w, cx)))
        };
        let review = || {
            let label = match self.comments_left() {
                Some(left) => format!("Review · {left}"),
                None => "Review".into(),
            };
            button("bring-review", label)
                .small()
                .acts_on(serial)
                .on_click(cx.listener(|this, _, w, cx| this.open_review(w, cx)))
        };
        // Who made something to look at wants to see it, and not its code.
        let show = |page: Option<PathBuf>| {
            page.map(|page| {
                let name = page.file_name().unwrap_or_default().to_string_lossy();
                button("bring-page", "Open page")
                    .small()
                    .tip(format!("Shows {name} in your browser"))
                    .acts_on(page)
                    .on_click(cx.listener(|this, page: &PathBuf, _, cx| {
                        this.open_page(page.clone(), cx);
                    }))
            })
        };
        let undo = || {
            button("bring-undo", "Undo")
                .small()
                .tip("Puts your project back to how it was. The thread keeps its changes")
                .acts_on(serial)
                .on_click(cx.listener(|this, _, _, cx| this.undo_adding(cx)))
        };
        Some(match &self.folders.step {
            Step::Idle if self.pull().is_some() => self.pull_bar(bar, says, review(), serial, cx),
            Step::Idle => {
                let work = self.folders.work.as_ref()?;
                let changed = files(work).len();
                // The same number as in the sidebar.
                let missing = self.folders.outside.map_or(changed, |outside| outside.files);
                if missing == 0 {
                    return None;
                }
                if self.folders.outside.is_some_and(|outside| outside.taken_out) {
                    return Some(self.taken_out(bar, serial, cx));
                }
                bar.child(says(format!(
                    "{} changed in this thread’s copy. Your project doesn’t have this yet.",
                    count(missing)
                )))
                .children(show(page(work)))
                .child(review())
                .child(
                    button("bring-ask", "Add to project…")
                        .small()
                        .main()
                        .acts_on(serial)
                        .on_click(cx.listener(|this, _, w, cx| this.ask_to_bring(w, cx))),
                )
            }
            Step::Asking(question) => self.question(question, bar, serial, window, cx),
            Step::Working(stop) => {
                let stop = stop.clone();
                let label = if stop.stopped() {
                    "Stopping…"
                } else {
                    "Adding to your project…"
                };
                bar.child(says(label.into())).child(
                    button("bring-stop", "Stop")
                        .small()
                        .acts_on(serial)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            stop.now();
                            cx.notify();
                        })),
                )
            }
            Step::Undoing => bar.child(says("Taking it back…".into())),
            Step::Done(Added {
                files,
                page,
                merged,
                left: meanwhile,
            }) => {
                let project = self.thread.read(|thread| thread.record().project.clone());
                // The tries that lost would ask to be added for good.
                let others = self.thread.engine().other_tries(self.thread.id());
                let others = (!others.is_empty()).then(|| {
                    let label = match others.len() {
                        1 => "Settle the other try".to_owned(),
                        count => format!("Settle the {count} other tries"),
                    };
                    // One of them can have gone on to something else since.
                    let named = others.iter().map(|other| match other.outside {
                        0 => format!("“{}”", other.title),
                        files => format!("“{}” · {} not added", other.title, count(files)),
                    });
                    let named = named.collect::<Vec<_>>().join("\n");
                    let ids: Vec<_> = others.into_iter().map(|other| other.id).collect();
                    button("bring-settle-others", label)
                        .small()
                        .tip(format!(
                            "Puts away the threads that were begun from this one or from the same one. They keep their work.\n{named}"
                        ))
                        .acts_on(ids)
                        .on_click(cx.listener(|_, ids: &Vec<String>, _, cx| {
                            cx.emit(SettleOthers(ids.clone()));
                        }))
                });
                let left = self.thread.engine().others_to_review(self.thread.id());
                let next = (left > 0).then(|| {
                    button("bring-next", "Review next")
                        .small()
                        .main()
                        .tip("Goes to the next thread whose work isn’t in your project yet")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ReviewNext)))
                });
                let more = match left {
                    0 => String::new(),
                    1 => " 1 more thread has work to review.".into(),
                    n => format!(" {n} more threads have work to review."),
                };
                let later = match meanwhile[..] {
                    [] => String::new(),
                    // Mostly a hook of the project, and it can be somebody else.
                    [_] => format!(
                        " {} changed meanwhile and isn’t added.",
                        names(meanwhile.iter())
                    ),
                    _ => format!(
                        " {} changed meanwhile and aren’t added.",
                        names(meanwhile.iter())
                    ),
                };
                bar.child(
                    says(format!("Added {} to your project.{later}{more}", count(*files)))
                        .text_color(ui::GOOD),
                )
                .children(show(page.clone()))
                .children(merged.as_ref().map(|_| undo()))
                .children(others)
                .child(
                    button("bring-show", open::SHOW)
                        .small()
                        .acts_on(project)
                        .on_click(cx.listener(|chat, project: &PathBuf, _, cx| {
                            chat.hand_over(|_| open::Task::Show(project.clone()), cx);
                        })),
                )
                .children(next)
                .child(close("Close"))
            }
            Step::Failed(why, added) => bar
                .items_start()
                .child(
                    says(match conflicts(why) {
                        // The merge comes last, so the commit before it was made.
                        true => format!("{why} Your changes are saved in this thread, and your project is as it was."),
                        false => why.clone(),
                    })
                        .id("bring-failed")
                        .debug_selector(|| "bring-failed".into())
                        .max_h(ui::pt(90.))
                        .overflow_y_scroll()
                        .text_color(ui::DANGER),
                )
                .children(self.way_on(why).map(|(label, request)| {
                    button("bring-resolve", label)
                        .small()
                        .main()
                        .acts_on(serial)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.ask_to(request.clone(), w, cx);
                        }))
                }))
                .child(match added {
                    Some(_) => undo(),
                    None => review(),
                })
                .children((added.is_none() && self.can_bring()).then(|| {
                    button("bring-ask", "Try again…")
                        .small()
                        .acts_on(serial)
                        .on_click(cx.listener(|this, _, w, cx| this.ask_to_bring(w, cx)))
                }))
                .child(close("Close")),
        })
    }

    /// The pull request of this thread, while that is where its work goes on.
    fn pull(&self) -> Option<PullRequest> {
        let pull = self
            .thread
            .read(|t| t.summary().pull.map(Cow::into_owned))?;
        (pull.stage != Stage::Closed && !self.thread.settled()).then_some(pull)
    }

    fn pull_bar(
        &self,
        bar: Div,
        says: impl Fn(String) -> Stateful<Div>,
        review: Button,
        serial: Serial,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(PullRequest {
            number,
            stage,
            checks,
            ..
        }) = self.pull()
        else {
            return bar;
        };
        let beyond = self.summary().beyond;
        let open = button("bring-pull", format!("Open #{number}"))
            .small()
            .acts_on(serial)
            .on_click(cx.listener(|this, _, w, cx| this.open_tool(Tool::GitHub, w, cx)));
        if stage == Stage::Merged {
            return bar
                .child(says(format!("Pull request #{number} was merged.")).text_color(ui::GOOD))
                .child(review)
                .child(
                    button("bring-settle", "Settle")
                        .small()
                        .main()
                        .tip("Puts this thread away. It keeps its work")
                        .acts_on(serial)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_settled(cx))),
                );
        }
        let is = if stage == Stage::Draft {
            "is a draft"
        } else {
            "is open"
        };
        let (told, failed) = match checks {
            Checks::None => (String::new(), None),
            Checks::Running => (" Its checks are running.".into(), None),
            Checks::Passed => (" All checks passed.".into(), None),
            Checks::Failed(names) => {
                // They were written by whoever set up the checks.
                let names: Vec<_> = names.iter().map(|name| visible(name)).collect();
                let names = names.join(", ");
                let (told, which) = match names.is_empty() {
                    true => (" Its checks failed.".to_owned(), String::new()),
                    false => (
                        format!(" These checks failed: {names}."),
                        format!(": {names}"),
                    ),
                };
                let request = format!(
                    "The checks of pull request #{number} failed{which}. Find out why, and fix it."
                );
                (told, Some(request))
            }
        };
        let bad = failed.is_some();
        let more = match beyond {
            true => " This thread has more work, which isn’t pushed yet.",
            false => "",
        };
        bar.child(
            says(format!("Pull request #{number} {is}.{told}{more}"))
                .when(bad, |text| text.text_color(ui::DANGER)),
        )
        .child(if beyond && !bad {
            review.main()
        } else {
            review
        })
        .child(if bad || beyond { open } else { open.main() })
        .children(failed.map(|request| {
            button("bring-fix", "Ask the agent to fix it")
                .small()
                .main()
                .tip("Puts the request into your message, so that you can change it first")
                .acts_on(serial)
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.ask_to(request.clone(), w, cx);
                }))
        }))
    }

    fn question(
        &self,
        question: &Question,
        bar: Div,
        serial: Serial,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Question {
            going_in,
            message,
            refused,
            ..
        } = question;
        let changed = going_in.count;
        let (project, base) = self.thread.read(|thread| {
            let record = thread.record();
            let base = record.worktree().and_then(|tree| tree.base.clone());
            (ui::path(&record.project), base.unwrap_or_default())
        });
        let text = match refused {
            Some(why) => div().text_color(ui::WARNING).child(why.clone()),
            None => div().text_color(ui::MUTED).child(format!(
                "{} will be saved in Git and added to {project}, on branch {base}. Git keeps the version you have now.",
                if changed == 1 { "It" } else { "They" }
            )),
        };
        // A small window has room for the buttons first.
        let most = (window.viewport_size().height * 0.18).min(px(170.));
        let list = refused.is_none().then(|| going_in.view(most, window, cx));
        let notes = going_in.notes().into_iter().filter(|_| refused.is_none());
        let notes = notes.map(|(id, text, colour)| note(id, text, colour));
        let left = self.comments_left().filter(|_| refused.is_none());
        let left = left.map(|left| {
            let text = format!("The agent hasn’t got your {left} in Changes yet.");
            note("bring-comments", text, ui::WARNING)
        });
        let about = div()
            .id("bring-about")
            .flex()
            .flex_col()
            .gap(px(8.))
            .min_h_0()
            .max_h(window.viewport_size().height * 0.25)
            .overflow_y_scroll()
            .child(text.debug_selector(|| "bring-text".into()))
            .children(left)
            .children(notes);
        let title = match refused {
            Some(_) => "These changes can’t be added yet".to_owned(),
            None => format!("Add {} to your project?", count(changed)),
        };
        let empty = message.read(cx).value().trim().is_empty();
        let cancel = if refused.is_some() { "Close" } else { "Cancel" };
        let buttons = div()
            .flex()
            .justify_end()
            .gap(px(8.))
            .child(
                button("bring-cancel", cancel)
                    .acts_on(serial)
                    .on_click(cx.listener(|this, _, w, cx| this.drop_question(w, cx))),
            )
            .when(refused.is_none(), |row| {
                row.child(
                    button("bring-confirm", format!("Add {}", count(changed)))
                        .when(!going_in.warns(), |button| button.main())
                        .when(empty, |button| {
                            button.off("Say in a few words what changed")
                        })
                        .acts_on(serial)
                        .on_click(cx.listener(|this, _, w, cx| this.bring(w, cx))),
                )
            });
        bar.flex_col()
            .items_stretch()
            .py(px(12.))
            .child(
                ui::said("bring-title", Role::Heading, &title)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(about)
            .children(list)
            .when(refused.is_none(), |bar| {
                bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().flex_shrink_0().child("What changed"))
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(message).aria_label("What changed")),
                        ),
                )
            })
            .child(buttons)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" {
                    this.drop_question(w, cx);
                    cx.stop_propagation();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use crate::index::names_a_secret;
    use std::path::Path;

    #[test]
    fn names_that_hold_secrets_are_known() {
        for name in [
            ".env",
            "a/.env.local",
            ".ENV",
            ".env-prod",
            "zz.env",
            "id_rsa",
            "certs/site.pem",
            "credentials.json",
            "client_secret_1.apps.json",
            ".npmrc",
            ".netrc",
            "AuthKey.p8",
        ] {
            assert!(names_a_secret(Path::new(name)), "{name}");
        }
        for name in [
            ".env.example",
            "example.env",
            "src/secrets.rs",
            "secrets.go",
            "id_rsa.pub",
            "secret.png",
            "environment.md",
            "keys.ts",
            "a.txt",
        ] {
            assert!(!names_a_secret(Path::new(name)), "{name}");
        }
    }
}
