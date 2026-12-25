//! Mention completion inserts a relative path, never the contents of a file.
use super::Chat;
use crate::{files, press::Press, ui};
use globe_engine::thread::Action;
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, MoveDown, MoveUp};
use std::{ops::Range, path::PathBuf};

#[derive(Default)]
pub(super) struct Mentions {
    task: Option<Task<()>>,
    paths: Vec<PathBuf>,
    selected: usize,
    visible: bool,
}

impl Chat {
    fn mention_token(&self, cx: &App) -> Option<(Range<usize>, String)> {
        let input = self.draft_field()?.read(cx);
        let value = input.value();
        let end = input.cursor();
        let before = value.get(..end)?;
        let start = before.rfind('@')?;
        if start > 0 && !before[..start].ends_with(char::is_whitespace) {
            return None;
        }
        let query = &before[start + 1..];
        if query.contains(char::is_whitespace) || query.starts_with('"') {
            return None;
        }
        Some((start..end, query.to_lowercase()))
    }

    pub(super) fn draft_changed(&mut self, cx: &mut Context<Self>) {
        self.track_reply(cx);
        self.keep_draft(cx);
        let visible = self.mention_token(cx).is_some();
        let menu = &mut self.mentions;
        menu.selected = 0;
        if visible && !menu.visible {
            let root = self.working_directory();
            self.mentions.task = Some(cx.spawn(async move |this, cx| {
                let paths = cx.background_spawn(async move { files::scan(&root) }).await;
                let _ = this.update(cx, |chat, cx| {
                    chat.mentions.task = None;
                    match paths {
                        Ok(paths) => chat.mentions.paths = paths,
                        Err(error) => {
                            let _ = chat.thread.desk(Action::Report(error));
                            chat.mentions.visible = false;
                        }
                    }
                    cx.notify();
                });
            }));
        } else if !visible {
            *menu = Mentions::default();
        }
        self.mentions.visible = visible;
        cx.notify();
    }

    fn choose_mention(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((range, query)) = self.mention_token(cx) else {
            return;
        };
        if !path.to_string_lossy().to_lowercase().contains(&query) {
            return;
        }
        self.mentions = Mentions::default();
        self.draft(window, cx).update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            input.replace(format!("{} ", files::mention(path)), window, cx);
        });
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn with_mentions(&self, mut root: Div, cx: &mut Context<Self>) -> Div {
        if !self.mentions.visible {
            return root;
        }
        let Some((_, query)) = self.mention_token(cx) else {
            return root;
        };
        let matches: Vec<_> = self
            .mentions
            .paths
            .iter()
            .filter(|path| path.to_string_lossy().to_lowercase().contains(&query))
            .take(4)
            .cloned()
            .collect();
        let count = matches.len();
        let selected = self.mentions.selected.min(count.saturating_sub(1));
        root = root.capture_action(cx.listener(|this, _: &Escape, _, cx| {
            cx.stop_propagation();
            this.mentions = Mentions::default();
            cx.notify();
        }));
        let mut list = div()
            .id("mentions")
            .debug_selector(|| "mentions".into())
            .max_h(px(110.))
            .overflow_y_scroll()
            .text_size(px(12.))
            .text_color(ui::TEXT);
        if let Some(chosen) = matches.get(selected).cloned() {
            root = root
                .capture_action(cx.listener(move |this, _: &Enter, w, cx| {
                    cx.stop_propagation();
                    this.choose_mention(&chosen, w, cx)
                }))
                .capture_action(cx.listener(move |this, _: &MoveUp, _, cx| {
                    cx.stop_propagation();
                    this.mentions.selected = (selected + count - 1) % count;
                    cx.notify();
                }))
                .capture_action(cx.listener(move |this, _: &MoveDown, _, cx| {
                    cx.stop_propagation();
                    this.mentions.selected = (selected + 1) % count;
                    cx.notify();
                }));
            for (i, path) in matches.into_iter().enumerate() {
                list = list.child(
                    div()
                        .id(("mention", i))
                        .debug_selector(|| format!("mention-{i}"))
                        .truncate()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .role(Role::ListBoxOption)
                        .aria_label(path.display().to_string())
                        .aria_selected(i == selected)
                        .map(|row| match i == selected {
                            true => row.bg(ui::SELECTED),
                            false => row.hover(|s| s.bg(ui::HOVER)),
                        })
                        .child(path.display().to_string())
                        .acts_on(path)
                        .on_click(cx.listener(|this, path: &PathBuf, w, cx| {
                            this.choose_mention(path, w, cx)
                        })),
                );
            }
        } else {
            list = list.child(if self.mentions.task.is_some() {
                "Finding files…"
            } else {
                "No matching files"
            });
        }
        root.child(list)
    }
}
