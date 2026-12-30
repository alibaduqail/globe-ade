//! Free text, file drafts and ACP validation live as long as the question card.
use super::{Body, Chat, attachments::Files};
use crate::accounts::Provider;
use globe_core::{
    runtime::acp_form::Form,
    session::{Ask, Request},
};
use globe_engine::thread::{AnswerTarget, Thread};
use gpui::{App, AppContext, Context, Entity, Focusable, Window};
use gpui_component::input::{InputEvent, InputState};

pub(in crate::chat) struct Fields {
    request: Request,
    turn: usize,
    schema: Option<Form>,
    inputs: Vec<Option<Entity<InputState>>>,
    pub(in crate::chat) files: Option<Entity<Files>>,
    pub(in crate::chat) target: Option<AnswerTarget>,
}

impl Fields {
    pub fn turn(thread: &Thread, request: &Request) -> Option<usize> {
        match &request.ask {
            Ask::Question { questions, .. }
                if thread.active_provider() == Provider::Acp
                    || (thread.record().session.turn_open()
                        && questions.iter().any(|q| q.allow_custom_answer)) =>
            {
                Some(thread.record().session.turns().len())
            }
            _ => None,
        }
    }

    pub fn matches(&self, request: &Request, turn: usize) -> bool {
        turn == self.turn && request == &self.request
    }

    pub fn current(&self, thread: &Thread) -> bool {
        let session = &thread.record().session;
        !thread.stopping()
            && thread.pending().is_none()
            && session.turn_open()
            && session.requests().first().is_some_and(|request| {
                Self::turn(thread, request).is_some_and(|turn| self.matches(request, turn))
            })
    }

    pub fn new(
        request: Request,
        turn: usize,
        acp: bool,
        target: Option<AnswerTarget>,
        window: &mut Window,
        cx: &mut Context<Chat>,
    ) -> Self {
        let mut schema = None;
        let mut inputs = Vec::new();
        if let Ask::Question { questions, input } = &request.ask {
            if acp {
                schema = Form::from_input(input).filter(|form| form.ask() == request.ask);
            }
            if !acp || schema.is_some() {
                for (i, question) in questions.iter().enumerate() {
                    inputs.push(
                        (question.allow_custom_answer || (acp && question.options.is_empty()))
                            .then(|| Self::editor(i, window, cx)),
                    );
                }
            }
        }
        let files = (target.is_some() && !inputs.is_empty()).then(|| Files::draft(cx));
        Self {
            request,
            turn,
            schema,
            inputs,
            files,
            target,
        }
    }

    fn editor(i: usize, window: &mut Window, cx: &mut Context<Chat>) -> Entity<InputState> {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Your answer"));
        cx.subscribe(&field, move |chat, field, event: &InputEvent, cx| {
            let Some(form) = chat.form() else { return };
            if form.input(i) != Some(&field) || !chat.thread.read(|thread| form.current(thread)) {
                return;
            }
            match event {
                InputEvent::Focus => chat.show_question(i, None),
                InputEvent::Change if !field.read(cx).value().is_empty() => {
                    if let Some(selected) = chat.choices.get_mut(i) {
                        selected.clear();
                    }
                }
                InputEvent::Change | InputEvent::Blur => {}
                _ => return,
            }
            cx.notify();
        })
        .detach();
        field
    }

    pub fn input(&self, i: usize) -> Option<&Entity<InputState>> {
        self.inputs.get(i)?.as_ref()
    }

    /// Read directly from the editors so a pending change event can never send
    /// the value from the previous frame.
    pub fn answers(&self, selected: &[Vec<String>], cx: &App) -> Result<Vec<Vec<String>>, String> {
        if self.inputs.is_empty() {
            return Err("This question format is unsupported. Skip it to continue.".into());
        }
        let answers = self
            .inputs
            .iter()
            .enumerate()
            .map(|(i, field)| {
                let value = field.as_ref().map(|input| input.read(cx).value());
                let Some(value) = value.filter(|value| !value.is_empty()) else {
                    return Ok(selected.get(i).cloned().unwrap_or_default());
                };
                // ACP validates literal strings against the provider's schema.
                if self.schema.is_some() {
                    return Ok(vec![value.to_string()]);
                }
                let text = value.trim();
                if text.is_empty() || text.contains('\0') {
                    return Err("Answer each question to continue.".to_owned());
                }
                Ok(vec![text.to_owned()])
            })
            .collect::<Result<Vec<_>, _>>()?;
        let files = self
            .files
            .as_ref()
            .map(|files| files.read(cx).ready())
            .transpose()?
            .unwrap_or_default();
        if let Some(form) = &self.schema {
            if files.is_empty() {
                form.check(&answers)?;
                return Ok(answers);
            }
            let attached = files
                .iter()
                .map(|file| file.info.clone())
                .collect::<Vec<_>>();
            let with_paths = self
                .target
                .as_ref()
                .and_then(|target| target.choices(&answers, &attached))
                .ok_or("Check the files before answering.")?;
            form.check(&with_paths)?;
        } else if answers.iter().enumerate().any(|(index, answer)| {
            answer.is_empty() && !files.iter().any(|file| file.info.question == index)
        }) {
            return Err("Answer each question to continue.".into());
        }
        Ok(answers)
    }
}

impl Chat {
    pub(in crate::chat) fn form(&self) -> Option<&Fields> {
        self.card.as_ref()?.form()
    }

    pub(in crate::chat) fn form_pending(&self) -> bool {
        self.thread.read(|thread| {
            thread.active_provider() == Provider::Acp
                && thread
                    .record()
                    .session
                    .requests()
                    .first()
                    .and_then(|request| Fields::turn(thread, request))
                    .is_some()
        })
    }

    pub(in crate::chat) fn form_focused(&self, window: &Window, cx: &App) -> bool {
        self.form().is_some_and(|form| {
            form.inputs
                .iter()
                .flatten()
                .any(|input| input.focus_handle(cx).is_focused(window))
        })
    }

    pub(in crate::chat) fn form_key(&self) -> Option<crate::press::Serial> {
        self.form()
            .map(|_| crate::press::Serial(self.request_serial))
    }

    pub(super) fn show_question(&self, question: usize, option: Option<usize>) {
        if let Some(Body::Question {
            questions,
            scroll,
            form,
        }) = self.card.as_ref().map(|card| &card.body)
        {
            let above: usize = questions
                .iter()
                .take(question)
                .enumerate()
                .map(|(i, q)| {
                    1 + q.options.len()
                        + usize::from(form.as_ref().and_then(|f| f.input(i)).is_some())
                })
                .sum();
            let field = form.as_ref().and_then(|f| f.input(question)).is_some();
            let offset = option.map_or(0, |i| i + usize::from(field));
            scroll.scroll_to_item(above + 1 + offset);
        }
    }
}
