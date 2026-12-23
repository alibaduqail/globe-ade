use super::{Chat, Provider, view::button};
use crate::models;
use gpui::{prelude::*, *};
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, path::PathBuf};

const MAX_ATTACHMENT: usize = 64 * 1024;

fn attachments(paths: Vec<PathBuf>) -> Result<String, String> {
    let mut result = String::new();
    for path in paths {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .replace(char::is_control, " ");
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(&path)
            .map_err(|e| format!("Cannot attach {name}. {e}"))?;
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err("Choose regular text files.".into());
        }
        let mut bytes = Vec::new();
        file.take((MAX_ATTACHMENT + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read {name}. {e}"))?;
        let text = std::str::from_utf8(&bytes)
            .ok()
            .filter(|s| !s.contains('\0'))
            .ok_or_else(|| format!("{name} is not a UTF-8 text file."))?;
        let fence =
            "`".repeat(3.max(text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0) + 1));
        result.push_str(&format!(
            "\n\nAttached file · {name}\n{fence}\n{text}\n{fence}\n"
        ));
        if result.len() > MAX_ATTACHMENT {
            return Err("Select up to 64 KiB of text per attachment batch.".into());
        }
    }
    Ok(result)
}

impl Chat {
    pub(super) fn attach_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Insert text in draft".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match choice.await {
                Ok(Ok(Some(paths))) => cx.background_spawn(async move { attachments(paths) }).await,
                Ok(Ok(None)) => return,
                _ => Err("Couldn’t select attachments.".into()),
            };
            let _ = cx.update(|window, cx| {
                this.update(cx, |chat, cx| {
                    if chat.archived() {
                        return;
                    }
                    match result {
                        Ok(text) => {
                            chat.draft(window, cx)
                                .update(cx, |input, cx| input.insert(text, window, cx));
                            chat.mentions = Default::default();
                            chat.error = None;
                        }
                        Err(error) => chat.error = Some(error),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn toggle_effort(&mut self, cx: &mut Context<Self>) {
        if self.checkout.preparing.is_some() {
            return;
        }
        if self.effort_choices.take().is_some() {
            cx.notify();
            return;
        }
        let model = self.model().clone();
        self.effort_choices = Some(Vec::new());
        if model.provider == Provider::Claude {
            self.effort_choices = Some(
                globe_core::runtime::CLAUDE_EFFORTS
                    .iter()
                    .map(|v| v.to_string())
                    .collect(),
            );
        } else {
            cx.spawn(async move |this, cx| {
                let requested = model.clone();
                let options = cx
                    .background_spawn(async move {
                        models::catalog().and_then(|rows| {
                            rows.into_iter()
                                .find(|row| {
                                    row.model.backend == model.backend
                                        && if model.id.is_none() {
                                            row.is_default
                                        } else {
                                            row.model == model
                                        }
                                })
                                .map(|row| row.efforts)
                                .filter(|v| !v.is_empty())
                                .ok_or_else(|| {
                                    "Choose a Codex model that advertises reasoning effort."
                                        .to_string()
                                })
                        })
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.model() != &requested || this.effort_choices.is_none() {
                        return;
                    }
                    match options {
                        Ok(values) => this.effort_choices = Some(values),
                        Err(error) => {
                            this.effort_choices = None;
                            this.error = Some(error);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn effort_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        button("effort", "Effort")
            .px(px(7.))
            .gap(px(4.))
            .text_size(px(12.))
            .child(
                div()
                    .max_w(px(58.))
                    .truncate()
                    .text_color(rgb(0xd5cafc))
                    .child(self.effort.clone().unwrap_or_else(|| "⌄".into())),
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_effort(cx)))
    }

    pub(super) fn effort_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let choices = self.effort_choices.as_ref()?;
        let mut options = div().flex().items_center().flex_wrap().gap(px(4.));
        if choices.is_empty() {
            return Some(
                options
                    .text_size(px(12.))
                    .child("Reading model capabilities…"),
            );
        }
        for value in std::iter::once(None).chain(choices.iter().cloned().map(Some)) {
            let label = value.clone().unwrap_or_else(|| "Inherit".into());
            options = options.child(
                div()
                    .id(format!("effort-{label}"))
                    .debug_selector(|| format!("effort-{label}"))
                    .rounded(px(6.))
                    .px(px(8.))
                    .py(px(5.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(value == self.effort, |row| row.bg(rgb(0x51476f)))
                    .hover(|row| row.bg(rgb(0x443e56)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.checkout.preparing.is_none() {
                            this.effort_choices = None;
                            this.effort = value.clone();
                            cx.notify();
                        }
                    })),
            );
        }
        Some(options)
    }
}
