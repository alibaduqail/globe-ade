//! One form per live provider request. A revised question invalidates the
//! previous controls, even if the server reuses its request ID.
use super::Server;
use crate::{
    chat::question_attachments::Files,
    glyph,
    press::Serial,
    ui::{self, button},
};
use globe_core::session::attachments::AnswerFile;
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use std::{collections::BTreeMap, sync::Arc};
use t3_client::{Command, DraftAnswer, Questions, Thread};

pub(super) struct Form {
    thread_id: String,
    environment: String,
    request: Arc<Questions>,
    files: Option<Entity<Files>>,
    fields: BTreeMap<String, Entity<InputState>>,
    selected: BTreeMap<String, Vec<String>>,
    revision: usize,
    scroll: ScrollHandle,
}

impl Form {
    fn revision(&self, cx: &App) -> (Serial, Option<Serial>) {
        (
            Serial(self.revision),
            self.files.as_ref().map(|files| files.read(cx).revision()),
        )
    }

    fn submission<'a>(
        &self,
        uploads: bool,
        cx: &'a App,
    ) -> Option<(BTreeMap<String, DraftAnswer>, &'a [AnswerFile])> {
        let drafts = self.values(cx);
        let files = match &self.files {
            Some(files) => files.read(cx).ready().ok()?,
            None => &[],
        };
        if !uploads && !files.is_empty() {
            return None;
        }
        let indices = files
            .iter()
            .map(|file| file.info.question)
            .collect::<Vec<_>>();
        self.request.answers_with_files(&drafts, &indices)?;
        Some((drafts, files))
    }

    fn values(&self, cx: &App) -> BTreeMap<String, DraftAnswer> {
        self.request
            .questions
            .iter()
            .map(|q| {
                let selected = self.selected.get(&q.id).cloned().unwrap_or_default();
                let text = self
                    .fields
                    .get(&q.id)
                    .map(|input| input.read(cx).value().to_string());
                (q.id.clone(), DraftAnswer { selected, text })
            })
            .collect()
    }
}

impl Server {
    fn answer_uploads(&self) -> bool {
        self.can_operate() && self.config.as_ref().is_some_and(|c| c.can_upload_answers)
    }

    pub(super) fn question_access(&mut self, cx: &mut Context<Self>) {
        let enabled = self.answer_uploads();
        if let Some(form) = &mut self.form {
            let uploads = enabled && form.request.questions.iter().any(|q| q.custom());
            if form.files.is_some() != uploads {
                form.files = uploads.then(|| Files::draft(cx));
                form.revision += 1;
            }
        }
    }

    pub(super) fn follow_questions(
        &mut self,
        thread: &Thread,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(next) = thread.questions.first() else {
            self.form = None;
            return;
        };
        let Some(environment) = self.config.as_ref().map(|c| c.environment_id.clone()) else {
            self.form = None;
            return;
        };
        let uploads = self.answer_uploads() && next.questions.iter().any(|q| q.custom());
        if self.form.as_ref().is_some_and(|f| {
            f.request == *next
                && f.thread_id == thread.id
                && f.environment == environment
                && f.files.is_some() == uploads
        }) {
            return;
        }
        self.form_id += 1;
        let mut fields = BTreeMap::new();
        for q in next.questions.iter().filter(|q| q.custom()) {
            let field = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("Your answer")
                    .default_value(q.initial_answer.clone().unwrap_or_default())
            });
            let id = q.id.clone();
            cx.subscribe(&field, move |s, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(form) = &mut s.form
                    && form.fields.get(&id) == Some(&input)
                {
                    form.revision += 1;
                    if !input.read(cx).value().trim().is_empty() {
                        form.selected.remove(&id);
                    }
                    cx.notify();
                }
            })
            .detach();
            fields.insert(q.id.clone(), field);
        }
        self.form = Some(Form {
            thread_id: thread.id.clone(),
            environment,
            request: next.clone(),
            files: uploads.then(|| Files::draft(cx)),
            fields,
            selected: BTreeMap::new(),
            revision: 0,
            scroll: ScrollHandle::new(),
        });
    }

    fn choose_answer(
        &mut self,
        question: &str,
        value: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_operate() || self.pending.is_some() {
            return;
        }
        let Some(form) = &mut self.form else {
            return;
        };
        let Some(q) = form.request.questions.iter().find(|q| q.id == question) else {
            return;
        };
        if !q.options.iter().any(|opt| opt.value() == value) {
            return;
        }
        if let Some(input) = form.fields.get(question) {
            input.update(cx, |input, cx| input.set_value("", w, cx));
        }
        let values = form.selected.entry(question.to_owned()).or_default();
        if let Some(index) = values.iter().position(|v| v == value) {
            if q.multi_select || q.required == Some(false) {
                values.remove(index);
            }
        } else {
            if !q.multi_select {
                values.clear();
            }
            values.push(value.to_owned());
        }
        form.revision += 1;
        cx.notify();
    }

    fn send_answers(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let Some(thread) = self.detail.as_ref().filter(|t| {
            t.id == form.thread_id
                && t.questions.first() == Some(&form.request)
                && self
                    .config
                    .as_ref()
                    .is_some_and(|c| c.environment_id == form.environment)
        }) else {
            return;
        };
        let Some((drafts, files)) = form.submission(self.answer_uploads(), cx) else {
            return;
        };
        let id = thread.id.clone();
        let thread_id = id.clone();
        let request = form.request.clone();
        let reply = if files.is_empty() {
            Command::Answer {
                thread_id,
                request,
                drafts,
            }
        } else {
            Command::AnswerWithFiles {
                thread_id,
                request,
                drafts,
                files: files.to_vec(),
            }
        };
        self.act(&id, reply, cx);
    }

    pub(super) fn questions(&self, cx: &Context<Self>) -> Option<Div> {
        let form = self.form.as_ref()?;
        let active = self.pending.is_none() && self.can_operate();
        let mut body = div()
            .id("remote-questions")
            .overflow_y_scroll()
            .track_scroll(&form.scroll)
            .max_h(px(190.))
            .flex()
            .flex_col()
            .gap(px(9.));
        for (number, q) in form.request.questions.iter().enumerate() {
            body = body
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::ACCENT)
                        .child(q.header.clone()),
                )
                .child(div().whitespace_normal().child(q.question.clone()));
            if let Some(min) = q.min_selections.filter(|_| q.multi_select) {
                body = body.child(
                    div()
                        .text_color(ui::MUTED)
                        .text_size(px(12.))
                        .child(format!("Choose at least {min}")),
                );
            }
            for (i, opt) in q.options.iter().enumerate() {
                let value = opt.value().to_string();
                let selected = form.selected.get(&q.id).is_some_and(|s| s.contains(&value));
                let key = (Serial(self.form_id), (q.id.clone(), value));
                body = body.child(
                    button(format!("answer-{number}-{i}"), opt.label.clone())
                        .small()
                        .quiet()
                        .selected(selected)
                        .w_full()
                        .justify_start()
                        .gap(px(8.))
                        .tip(opt.preview.as_ref().unwrap_or(&opt.description).clone())
                        .when(selected, |b| {
                            b.child(glyph::CHECK.draw(px(14.), ui::ACCENT))
                        })
                        .child(div().min_w_0().truncate().child(opt.label.clone()))
                        .when(!active, |b| b.off("A live writable connection is required"))
                        .acts_on(key)
                        .on_click(cx.listener(
                            |s,
                             (form_id, (question, value)): &(Serial, (String, String)),
                             w,
                             cx| {
                                if *form_id == Serial(s.form_id) {
                                    s.choose_answer(question, value, w, cx);
                                }
                            },
                        )),
                );
            }
            if let Some(field) = form.fields.get(&q.id)
                && self.can_operate()
            {
                let files = form.files.as_ref().filter(|_| self.answer_uploads());
                body = body.child(
                    div()
                        .id(("remote-answer-field", number))
                        .debug_selector(move || format!("remote-answer-field-{number}"))
                        .flex_shrink_0()
                        .w_full()
                        .child(Files::field(
                            field,
                            q.header.clone().into(),
                            number,
                            files,
                            active,
                            cx,
                        )),
                );
            }
        }
        let ready = active && form.submission(self.answer_uploads(), cx).is_some();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(7.))
                .p(px(12.))
                .rounded(px(12.))
                .border_1()
                .border_color(ui::ASKS)
                .bg(ui::RAISED)
                .w_full()
                .text_size(px(13.))
                .child(body)
                .when(self.can_operate(), |s| {
                    s.child(
                        button("submit-answers", "Send answers")
                            .main()
                            .small()
                            .when(!ready, |b| b.off("Answer all required questions"))
                            .acts_on((Serial(self.form_id), form.revision(cx)))
                            .on_click(cx.listener(
                                |s, (form_id, rev): &(Serial, (Serial, Option<Serial>)), _, cx| {
                                    if *form_id == Serial(s.form_id)
                                        && s.form
                                            .as_ref()
                                            .is_some_and(|form| *rev == form.revision(cx))
                                    {
                                        s.send_answers(cx);
                                    }
                                },
                            )),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{self, Fixture};
    use gpui::{ClipboardItem, Image, ImageFormat, TestAppContext};
    use serde_json::json;
    use std::sync::Arc;
    use t3_client::{Command, Event};

    #[gpui::test]
    fn connected_question_attachments_require_a_capability_and_a_live_submission(
        cx: &mut TestAppContext,
    ) {
        let mut f = Fixture::new(cx, false);
        let mut detail = fixture::detail();
        detail.questions.push(Arc::new(
            serde_json::from_value(json!({
                "requestId":"r", "questions":[{"id":"0","header":"Sample","question":"Show me",
                    "options":[],"allowCustomAnswer":true,"required":true}]
            }))
            .unwrap(),
        ));
        f.event(Event::Thread(detail.clone()));
        assert!(f.w.debug_bounds("attach-answer-0").is_none());
        let mut config = fixture::config(false);
        config.can_upload_images = true;
        config.can_upload_answers = true;
        f.event(Event::Config(config));
        f.event(Event::Thread(detail.clone()));
        f.assert_visible("attach-answer-0");
        f.click("remote-answer-field-0");
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        f.w.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            png.into_inner(),
        )));
        f.w.simulate_keystrokes("secondary-v");
        f.w.run_until_parked();
        f.assert_visible("remove-answer-0-0");
        f.event(Event::Config(fixture::config(false)));
        assert!(f.w.debug_bounds("remove-answer-0-0").is_none());
        assert!(f.w.debug_bounds("attach-answer-0").is_none());
        let mut config = fixture::config(false);
        config.can_upload_images = true;
        config.can_upload_answers = true;
        f.event(Event::Config(config));
        f.assert_visible("attach-answer-0");
        assert!(f.w.debug_bounds("remove-answer-0-0").is_none());
        f.click("remote-answer-field-0");
        f.w.simulate_keystrokes("secondary-v");
        f.w.run_until_parked();
        f.assert_visible("remove-answer-0-0");
        f.event(Event::Thread(detail));
        assert!(f.commands.is_empty());
        f.click("submit-answers");
        let Command::AnswerWithFiles {
            thread_id,
            request,
            files,
            ..
        } = f.commands.try_recv().unwrap()
        else {
            panic!("expected just this answer")
        };
        assert_eq!(thread_id, "thread");
        assert_eq!(request.request_id, "r");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].info.question, 0);
        f.server.read_with(f.w, |server, cx| {
            assert!(server.images.is_empty());
            assert_eq!(server.draft.read(cx).value().as_str(), "Remote draft");
        });
        f.event(Event::Thread(fixture::detail()));
        assert!(f.w.debug_bounds("remove-answer-0-0").is_none());
    }
}
