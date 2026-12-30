//! One send starts the selected model in this draft and each other model in
//! a new thread. Keep the original draft until its own agent accepts it.
use super::{Chat, Page};
use crate::{
    history::Record,
    models::{self, Model},
    press::Subject,
    ui,
};
use globe_core::runtime::{InteractionMode, Permissions};
use globe_engine::thread::{Action, Done, Message, Thread, WorkspaceChoice};
use gpui::{prelude::*, *};
use std::path::PathBuf;

/// Everything the siblings inherit from the send. They never read the active
/// project or its defaults to find out what to run.
pub(crate) struct SiblingRuns {
    project: PathBuf,
    models: Vec<Model>,
    base: String,
    prompt: Message,
    effort: Option<String>,
    interaction: InteractionMode,
}

impl EventEmitter<SiblingRuns> for Chat {}

impl SiblingRuns {
    pub(crate) fn records(&self) -> impl Iterator<Item = (&Model, Record)> {
        self.models.iter().skip(1).rev().map(|model| {
            let mut record = Record::new_worktree(self.project.clone(), self.base.clone());
            record.model = Some(model.clone());
            record.draft.clone_from(&self.prompt.text);
            record.interaction = self.interaction;
            record.effort.clone_from(&self.effort);
            (model, record)
        })
    }

    fn submit(
        &self,
        chat: &mut Chat,
        models: &[Model],
        window: &mut Window,
        cx: &mut Context<Chat>,
    ) -> bool {
        let sent = chat.send_draft(window, cx, |_| Action::SubmitWorktree {
            message: self.prompt.clone(),
            models: models.to_vec(),
            base: self.base.clone(),
            effort: self.effort.clone(),
            interaction: self.interaction,
        });
        cx.notify();
        sent == Ok(Done::Yes)
    }

    pub(crate) fn submit_sibling(
        &self,
        chat: &mut Chat,
        model: &Model,
        window: &mut Window,
        cx: &mut Context<Chat>,
    ) {
        // Even a refusal before checkout leaves a saved, editable draft.
        chat.save(cx);
        self.submit(chat, std::slice::from_ref(model), window, cx);
    }
}

#[derive(Hash)]
struct RunSubject {
    models: Vec<Model>,
    base: String,
    draft: SharedString,
    effort: Option<String>,
    plan: bool,
    supervised: bool,
}
impl Subject for RunSubject {}

impl Chat {
    pub(super) fn can_choose_runs(&self, cx: &App) -> bool {
        matches!(self.page, Page::Chat)
            && !self.in_scratch(cx)
            && self.outgoing.is_none()
            && !self.pictures.sending()
            && !self.tools.at_work(cx)
            && self.comments.count == 0
            && !self
                .tools
                .review
                .as_ref()
                .is_some_and(|review| review.read(cx).has_commit_message(cx))
            && !self.branching
            && self.thread.read(|thread| {
                let record = thread.record();
                thread.repository()
                    && thread.comparison_pin().is_none()
                    && thread.open()
                    && !thread.at_work()
                    && thread.queue().is_empty()
                    && record.unsent()
                    && record.origin.is_none()
                    && record.parent().is_none()
            })
    }

    pub(super) fn choose_runs(
        &mut self,
        models: &[Model],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_models = models.to_vec();
        if !self.can_choose_runs(cx) {
            self.close_picker(cx);
            self.refuse_runs(
                "Choose several models in a new Git thread with no running tools.",
                cx,
            );
            return;
        }
        if self.thread.read(Thread::workspace_choice) == WorkspaceChoice::Project {
            if self
                .thread
                .desk(Action::SetWorkspace(WorkspaceChoice::NewWorktree))
                != Ok(Done::Yes)
            {
                self.close_picker(cx);
                self.refuse_runs("Choose New worktree to run several models.", cx);
                return;
            }
            self.opening = None;
            self.close_tools(window, cx);
        }
        if self
            .thread
            .desk(Action::SetModel(models[0].clone()))
            .is_err()
        {
            self.close_picker(cx);
            self.refuse_runs("The model could not be selected. Check the connection and choose the models again.", cx);
            return;
        }
        self.commands_changed(cx);
        cx.notify();
    }

    fn refuse_runs(&self, why: &str, cx: &mut Context<Self>) {
        let _ = self.thread.desk(Action::Report(why.into()));
        cx.notify();
    }

    fn run_base(&self) -> String {
        self.thread.read(|thread| {
            let record = thread.record();
            let base = match record.worktree() {
                Some(tree) => tree.base.as_deref(),
                None => record.worktree_base().or_else(|| self.base_now()),
            };
            base.unwrap_or("HEAD").to_owned()
        })
    }

    pub(super) fn runs_subject(&self, cx: &App) -> impl Subject + use<> {
        (!self.run_models.is_empty()).then(|| {
            let base = self.run_base();
            let draft = self.draft_value(cx);
            self.thread.read(|thread| RunSubject {
                models: self.run_models.clone(),
                base,
                draft,
                effort: thread.record().effort.clone(),
                plan: thread.record().interaction == InteractionMode::Plan,
                supervised: thread.record().permissions == Permissions::Manual,
            })
        })
    }

    pub(super) fn runs_summary(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.run_models.is_empty() {
            return None;
        }
        let count = self.run_models.len();
        let names = self
            .run_models
            .iter()
            .map(|model| models::name(model, cx))
            .collect::<Vec<_>>()
            .join(" · ");
        let title = format!("{count} runs · Separate worktrees from {}", self.run_base());
        let label = format!("{title}. {names}");
        Some(
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .child(
                    ui::said("selected-models", Role::Label, &label)
                        .debug_selector(move || format!("model-runs-{count}"))
                        .min_w_0()
                        .flex_1()
                        .max_h(ui::pt(78.))
                        .overflow_y_scroll()
                        .child(
                            div()
                                .text_color(ui::STRONG)
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(names),
                )
                .child(
                    ui::button("one-model", "Use one")
                        .quiet()
                        .small()
                        .tip(format!(
                            "Keep only {}",
                            models::name(&self.run_models[0], cx)
                        ))
                        .acts_on(self.run_models.clone())
                        .on_click(cx.listener(|chat, _, window, cx| {
                            chat.run_models.clear();
                            let _ = chat.thread.desk(Action::ClearError);
                            chat.focus_draft(window, cx);
                            cx.notify();
                        })),
                ),
        )
    }

    pub(super) fn submit_runs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pictures.adding() {
            return self.refuse_runs("Wait for attachments to finish before sending.", cx);
        }
        if !self.pictures.list.is_empty() {
            return self.refuse_runs("Remove attachments or choose one model before sending.", cx);
        }
        let prompt = self.draft_message(cx);
        if prompt.is_blank() {
            return;
        }
        // Long pastes become file mentions private to the original thread.
        if let Some(folder) = self.thread.read(Thread::pasted_folder)
            && prompt
                .text
                .contains(crate::files::mention(&folder).trim_end_matches('"'))
        {
            return self.refuse_runs("Pasted files belong to this thread. Remove the file reference or choose one model.", cx);
        }
        if !self.can_choose_runs(cx) {
            return self.refuse_runs(
                "The thread changed. Start a new Git thread or choose one model.",
                cx,
            );
        }
        let base = self.run_base();
        let runs = self.thread.read(|thread| SiblingRuns {
            project: thread.record().project.clone(),
            models: self.run_models.clone(),
            base,
            prompt,
            effort: thread.record().effort.clone(),
            interaction: thread.record().interaction,
        });
        if runs.submit(self, &runs.models, window, cx) {
            self.run_models.clear();
            cx.emit(runs);
        }
    }
}
