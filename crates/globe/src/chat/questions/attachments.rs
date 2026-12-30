//! One draft belongs to one question card. It never enters the composer or a
//! reconnect queue. Dropping the card invalidates the picker's weak handle.
use crate::{
    pictures::{self, Origin},
    press::Serial,
    ui::{self, button},
};
use globe_core::session::attachments::{AnswerFile, MAX_BYTES, MAX_FILES, MAX_IMAGES, Media};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputState};
use pictures::LIMIT;

fn prepare(question: usize, origin: Origin) -> Result<AnswerFile, String> {
    let file = pictures::prepare_with_limit(origin, MAX_BYTES as u64)?;
    let media = file.media();
    AnswerFile::new(question, file.name, media, file.data).ok_or_else(|| LIMIT.into())
}

#[derive(Default)]
pub(crate) struct Files {
    files: Vec<AnswerFile>,
    working: Option<usize>,
    problem: Option<(usize, String)>,
    revision: usize,
}

impl Files {
    pub(crate) fn draft<T: 'static>(cx: &mut Context<T>) -> Entity<Self> {
        let files = cx.new(|_| Self::default());
        cx.observe(&files, |_, _, cx| cx.notify()).detach();
        files
    }

    pub(crate) fn revision(&self) -> Serial {
        Serial(self.revision)
    }

    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.files.clear();
        self.working = None;
        self.problem = None;
        self.revision += 1;
        cx.notify();
    }

    pub(crate) fn ready(&self) -> Result<&[AnswerFile], &'static str> {
        if self.working.is_some() {
            return Err("Wait for the files to finish preparing.");
        }
        if self.problem.is_some() {
            return Err("Review the attachment error before answering.");
        }
        Ok(&self.files)
    }

    pub(crate) fn begin(&mut self, question: usize, cx: &mut Context<Self>) -> Serial {
        self.working = Some(question);
        self.problem = None;
        self.revision += 1;
        cx.notify();
        self.revision()
    }

    pub(crate) fn finish(
        &mut self,
        ticket: Serial,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.revision() != ticket {
            return false;
        }
        self.problem = self.working.take().zip(error);
        self.revision += 1;
        cx.notify();
        true
    }

    fn pick(&mut self, question: usize, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        let ticket = self.begin(question, cx);
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            let choice = choice.await;
            let _ = this.update(cx, |draft, cx| {
                if draft.revision() != ticket {
                    return;
                }
                match choice {
                    Ok(Ok(Some(paths))) => draft.prepare(
                        question,
                        ticket,
                        paths
                            .into_iter()
                            .take(MAX_FILES + 1)
                            .map(Origin::File)
                            .collect(),
                        cx,
                    ),
                    Ok(Err(_)) => {
                        draft.finish(ticket, Some("Could not open the file picker.".into()), cx);
                    }
                    _ => {
                        draft.finish(ticket, None, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn paste(&mut self, question: usize, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut origins = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
                _ => None,
            })
            .flatten()
            .take(MAX_FILES + 1)
            .cloned()
            .map(Origin::File)
            .collect::<Vec<_>>();
        if origins.is_empty() && item.text().is_none() {
            let mut remaining = MAX_BYTES;
            for entry in item.entries() {
                if let ClipboardEntry::Image(image) = entry {
                    if self.working.is_some() {
                        return true;
                    }
                    if image.bytes.len() > remaining || origins.len() >= MAX_IMAGES {
                        let ticket = self.begin(question, cx);
                        self.finish(ticket, Some(LIMIT.into()), cx);
                        return true;
                    }
                    remaining -= image.bytes.len();
                    origins.push(Origin::Copied(image.bytes.clone()));
                }
            }
        }
        if origins.is_empty() {
            return false;
        }
        if self.working.is_none() {
            let ticket = self.begin(question, cx);
            self.prepare(question, ticket, origins, cx);
        }
        true
    }

    fn prepare(
        &mut self,
        question: usize,
        ticket: Serial,
        origins: Vec<Origin>,
        cx: &mut Context<Self>,
    ) {
        if self.files.len() + origins.len() > MAX_FILES {
            self.finish(ticket, Some(LIMIT.into()), cx);
            return;
        }
        let mut bytes = self
            .files
            .iter()
            .map(|file| file.info.size_bytes)
            .sum::<usize>();
        let mut images = self
            .files
            .iter()
            .filter(|file| file.info.media != Media::File)
            .count();
        let job = cx.background_executor().spawn(async move {
            let mut prepared = Vec::new();
            for origin in origins {
                let file = prepare(question, origin)?;
                bytes += file.info.size_bytes;
                images += usize::from(file.info.media != Media::File);
                if bytes > MAX_BYTES || images > MAX_IMAGES {
                    return Err(LIMIT.to_string());
                }
                prepared.push(file);
            }
            Ok(prepared)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |draft, cx| {
                if draft.revision() == ticket {
                    let error = result.map(|files| draft.files.extend(files)).err();
                    draft.finish(ticket, error, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn field(
        field: &Entity<InputState>,
        label: SharedString,
        question: usize,
        files: Option<&Entity<Self>>,
        active: bool,
        cx: &App,
    ) -> Div {
        let input = Input::new(field)
            .disabled(!active)
            .w_full()
            .aria_label(label);
        let body = div().flex().flex_col().w_full().gap(px(4.));
        let Some(files) = files else {
            return body.child(input);
        };
        let state = files.read(cx);
        let handle = files.downgrade();
        let input = input.on_paste(move |item, _, cx| {
            active
                && handle
                    .update(cx, |draft, cx| draft.paste(question, item, cx))
                    .unwrap_or(false)
        });
        let editable = active && state.working.is_none();
        let handle = files.downgrade();
        let attach = button(format!("attach-answer-{question}"), "Attach files")
            .small()
            .quiet()
            .flex_shrink_0()
            .tip("Choose files or paste an image in this answer")
            .when(!editable, |button| {
                button.off("Wait for this operation to finish")
            })
            .acts_on((files.entity_id(), Serial(question)))
            .on_click(move |_, _, cx| {
                let _ = handle.update(cx, |draft, cx| draft.pick(question, cx));
            });
        let mut body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(attach)
                .child(div().flex_1().min_w_0().child(input)),
        );
        for (i, file) in state
            .files
            .iter()
            .filter(|file| file.info.question == question)
            .enumerate()
        {
            let handle = files.downgrade();
            let name = globe_core::readable::visible(&file.info.name).into_owned();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .child(div().min_w_0().flex_1().truncate().child(name.clone()))
                    .child(
                        button(format!("remove-answer-{question}-{i}"), "Remove")
                            .small()
                            .quiet()
                            .tip(format!("Remove {name}"))
                            .when(!editable, |button| {
                                button.off("Wait for this operation to finish")
                            })
                            .acts_on(file.info.id.clone())
                            .on_click(move |id, _, cx| {
                                let _ = handle.update(cx, |draft, cx| {
                                    if draft.working.is_none() {
                                        draft.files.retain(|file| &file.info.id != id);
                                        draft.revision += 1;
                                        cx.notify();
                                    }
                                });
                            }),
                    ),
            );
        }
        if state.working == Some(question) {
            body = body.child(
                div()
                    .text_color(ui::MUTED)
                    .text_size(px(12.))
                    .child("Preparing files…"),
            );
        }
        if let Some((_, error)) = state.problem.as_ref().filter(|(q, _)| *q == question) {
            let handle = files.downgrade();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.))
                            .child(error.clone()),
                    )
                    .child(
                        button(format!("dismiss-answer-{question}"), "Dismiss")
                            .small()
                            .quiet()
                            .acts_on((files.entity_id(), state.revision()))
                            .on_click(move |(_, revision), _, cx| {
                                let _ = handle.update(cx, |draft, cx| {
                                    draft.finish(*revision, None, cx);
                                });
                            }),
                    ),
            );
        }
        body
    }
}
