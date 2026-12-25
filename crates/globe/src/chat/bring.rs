//! What a chat says about the folders around it: what a new thread's copy will
//! lack, and what a thread did that the project doesn't have yet, with one way to
//! bring that in. Git answers in the background, never while drawing.
use super::Chat;
use crate::{
    open,
    press::Serial,
    ui::{self, button},
};
use globe_core::git::{self, Area, Changes, Standing, Stop};
use globe_engine::{accounts::Provider, thread::Thread};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

#[derive(Default)]
pub(super) struct Folders {
    /// The project's own folder, for a thread that will start from it.
    standing: Option<Standing>,
    /// The project tells Claude Code something that it won't read here.
    instructions: bool,
    /// What the thread's copy has and the project doesn't.
    work: Option<Arc<Changes>>,
    looking: Option<Task<()>>,
    was_busy: bool,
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
    /// So many files are in the project now.
    Done(usize),
    Failed(String),
}

struct Question {
    work: Arc<Changes>,
    message: Entity<InputState>,
    /// Why it can't be done now.
    refused: Option<String>,
}

/// The files that the project doesn't have as they are here.
fn files(work: &Changes) -> BTreeSet<&PathBuf> {
    let missing = work
        .files
        .iter()
        .filter(|file| file.area != Area::Committed || !work.merged);
    missing.map(|file| &file.path).collect()
}

fn count(files: usize) -> String {
    match files {
        1 => "1 file".into(),
        _ => format!("{files} files"),
    }
}

fn names<'a>(files: impl ExactSizeIterator<Item = &'a PathBuf>) -> String {
    let more = files.len().saturating_sub(3);
    let mut names: Vec<_> = files.take(3).map(|f| f.display().to_string()).collect();
    if more > 0 {
        names.push(format!("{more} more"));
    }
    names.join(", ")
}

fn note(id: &'static str, text: String, color: ui::Shade) -> Div {
    div()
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
            let fresh = record.unsent() && record.worktree().is_none();
            (record.project.clone(), fresh, thread.target())
        });
        if self.thread.busy() || self.thread.archived() || !fresh && target.is_none() {
            return;
        }
        let repository = self.thread.repository();
        self.folders.looking = Some(cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async move {
                let standing = (fresh && repository).then(|| git::standing(&project));
                let instructions =
                    ["CLAUDE.md", ".claude/CLAUDE.md"].map(|file| project.join(file).is_file());
                let work = target
                    .filter(|_| !fresh)
                    .map(|target| git::changes(&target));
                (standing, instructions.contains(&true), work)
            });
            let (standing, instructions, work) = found.await;
            let _ = this.update(cx, |chat, cx| {
                // A folder that Git can't read says so once it is used.
                let standing = standing.and_then(Result::ok);
                let work = work.and_then(Result::ok).map(Arc::new);
                let folders = &mut chat.folders;
                if folders.standing != standing
                    || folders.instructions != instructions
                    || folders.work != work
                {
                    folders.standing = standing;
                    folders.instructions = instructions;
                    folders.work = work;
                    cx.notify();
                }
            });
        }));
    }

    /// The branch that a new thread starts from, unless another one is chosen.
    pub(super) fn base_now(&self) -> Option<&str> {
        self.folders.standing.as_ref()?.branch.as_deref()
    }

    /// A reply can change files, so its end is when to look.
    pub(super) fn follow_reply(&mut self, cx: &mut Context<Self>) {
        let busy = self.thread.busy();
        if busy != std::mem::replace(&mut self.folders.was_busy, busy) && !busy {
            if !matches!(self.folders.step, Step::Working(_)) {
                self.set_step(Step::Idle, cx);
            }
            self.look_at_folders(cx);
        }
    }

    /// Whether the thread's work is on its way into the project, so that no
    /// prompt may change it.
    pub(super) fn bringing(&self) -> bool {
        matches!(self.folders.step, Step::Working(_))
    }

    fn set_step(&mut self, step: Step, cx: &mut Context<Self>) {
        self.folders.step = step;
        self.folders.revision += 1;
        self.hold();
        cx.notify();
    }

    /// What will happen to the user's files, for a thread without a prompt.
    pub(super) fn folder_notes(&self, scratch: bool) -> Vec<Div> {
        let (copy, awaits_commit, project) = self.thread.read(|thread| {
            let copy = thread.record().worktree().is_some() || thread.repository();
            let project = thread.record().project.clone();
            (copy, Thread::awaits_commit(thread), project)
        });
        let directly =
            "The agent changes the files in this folder directly. Globe can’t undo that.";
        let mut notes = vec![note(
            "folder-note",
            if copy {
                "The agent works on a copy of this project. Bring its changes back when you like them.".into()
            } else if awaits_commit {
                format!(
                    "{directly} Once this project has a first commit in Git, each new thread works on a copy."
                )
            } else if scratch {
                format!(
                    "You haven’t opened a project yet, so the agent works in a folder that Globe made. Globe can’t undo what it changes there: {}",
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
        if self.folders.instructions && self.thread.choice().provider == Provider::Claude {
            notes.push(note(
                "claude-rules",
                "Claude Code doesn’t read this project’s CLAUDE.md by itself in Globe. If its rules matter, ask Claude to read it first.".into(),
                ui::MUTED,
            ));
        }
        notes
    }

    fn ask_to_bring(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(work), Some(target)) = (&self.folders.work, self.thread.read(Thread::target))
        else {
            return;
        };
        let work = work.clone();
        self.folders.looking = Some(cx.spawn_in(window, async move |this, cx| {
            let (work, refused) = cx
                .background_spawn(async move {
                    // What the question counts is what comes along.
                    let work = git::changes(&target).map_or(work, Arc::new);
                    let refused = match git::standing(&target.project) {
                        Ok(standing) => standing.refuses(&target, &work),
                        Err(why) => Some(why),
                    };
                    (work, refused)
                })
                .await;
            let _ =
                this.update_in(cx, |chat, window, cx| {
                    if chat.thread.busy() {
                        return;
                    }
                    let title = chat.thread.read(|t| t.record().heading().into_owned());
                    let message = cx.new(|cx| InputState::new(window, cx).default_value(title));
                    cx.subscribe_in(&message, window, |chat, _, event: &InputEvent, w, cx| {
                        match event {
                            InputEvent::PressEnter { .. } => chat.bring(w, cx),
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
                            work,
                            message,
                            refused,
                        }),
                        cx,
                    );
                });
        }));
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
        let count = files(&work).len();
        let stop = Stop::default();
        self.set_step(Step::Working(stop.clone()), cx);
        self.focus(window, cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { git::bring_home(&target, &work, &message, &stop) })
                .await;
            let _ = this.update(cx, |chat, cx| {
                let step = match result {
                    Ok(()) => Step::Done(count),
                    Err(why) => Step::Failed(why),
                };
                chat.set_step(step, cx);
                chat.look_at_folders(cx);
            });
        })
        .detach();
    }

    fn drop_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_step(Step::Idle, cx);
        self.focus(window, cx);
    }

    /// The next step for a thread that changed files in its copy.
    pub(super) fn bring_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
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
        let says = |text: String| div().flex_1().min_w(ui::pt(200.)).child(text);
        let close = |label: &'static str| {
            button("bring-close", label)
                .small()
                .quiet()
                .acts_on(serial)
                .on_click(cx.listener(|this, _, w, cx| this.drop_question(w, cx)))
        };
        let review = || {
            button("bring-review", "Review")
                .small()
                .acts_on(serial)
                .on_click(cx.listener(|this, _, w, cx| this.open_review(w, cx)))
        };
        Some(match &self.folders.step {
            Step::Idle => {
                let changed = files(self.folders.work.as_ref()?).len();
                if changed == 0 {
                    return None;
                }
                bar.child(says(format!(
                    "{} changed in this thread’s copy. Your project doesn’t have this yet.",
                    count(changed)
                )))
                .child(review())
                .child(
                    button("bring-ask", "Add to project…")
                        .small()
                        .main()
                        .acts_on(serial)
                        .on_click(cx.listener(|this, _, w, cx| this.ask_to_bring(w, cx))),
                )
            }
            Step::Asking(question) => self.question(question, bar, serial, cx),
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
            Step::Done(changed) => {
                let project = self.thread.read(|thread| thread.record().project.clone());
                bar.child(
                    says(format!("Added {} to your project.", count(*changed)))
                        .text_color(ui::GOOD),
                )
                .child(
                    button("bring-show", open::SHOW)
                        .small()
                        .acts_on(project)
                        .on_click(cx.listener(|chat, project: &PathBuf, _, cx| {
                            chat.hand_over(|_| open::Task::Show(project.clone()), cx);
                        })),
                )
                .child(close("Close"))
            }
            Step::Failed(why) => bar
                .items_start()
                .child(
                    says(why.clone())
                        .id("bring-failed")
                        .debug_selector(|| "bring-failed".into())
                        .max_h(ui::pt(90.))
                        .overflow_y_scroll()
                        .text_color(ui::DANGER),
                )
                .child(review())
                .child(close("Close")),
        })
    }

    fn question(
        &self,
        question: &Question,
        bar: Div,
        serial: Serial,
        cx: &mut Context<Self>,
    ) -> Div {
        let Question {
            work,
            message,
            refused,
        } = question;
        let changed = files(work);
        let (project, base) = self.thread.read(|thread| {
            let record = thread.record();
            let base = record.worktree().and_then(|tree| tree.base.clone());
            (ui::path(&record.project), base.unwrap_or_default())
        });
        let text = match refused {
            Some(why) => div().text_color(ui::WARNING).child(why.clone()),
            None => div().text_color(ui::MUTED).child(format!(
                "{} will be saved in Git and added to {project}, on branch {base}. Git keeps the version you have now.",
                names(changed.iter().copied())
            )),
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
                    button("bring-confirm", format!("Add {}", count(changed.len())))
                        .main()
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
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(match refused {
                        Some(_) => "These changes can’t be added yet".to_owned(),
                        None => format!("Add {} to your project?", count(changed.len())),
                    }),
            )
            .child(text.debug_selector(|| "bring-text".into()))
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
