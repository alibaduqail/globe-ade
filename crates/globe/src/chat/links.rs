use super::{Action, Chat, Refusal, Tool};
use crate::{
    glyph,
    press::Fixed,
    ui::{self, button},
};
use globe_core::git::github::{self, Checks, Stage};
use globe_engine::links::{Edit, Item, Kind};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};

pub(super) struct Links {
    pub(super) input: Entity<InputState>,
    note: Option<String>,
    project: Option<String>,
    confirm: Option<String>,
}

impl Chat {
    pub(super) fn show_links(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let links = self.tools.links.get_or_insert_with(|| {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Pull request or issue URL"));
            Self::subscribe_here(
                cx,
                &input,
                window,
                |chat, field, event: &InputEvent, w, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && chat.tools.active == Some(Tool::Links)
                        && chat
                            .tools
                            .links
                            .as_ref()
                            .is_some_and(|links| &links.input == field)
                    {
                        chat.add_link(w, cx);
                    }
                },
            )
            .detach();
            Links {
                input,
                note: None,
                project: None,
                confirm: None,
            }
        });
        links.confirm = None;
        links.project = None;
        let field = links.input.clone();
        let root = self.working_directory();
        cx.spawn(async move |chat, cx| {
            let repo = cx
                .background_spawn(async move { github::origin_name(&root).ok() })
                .await;
            let _ = chat.update(cx, |chat, cx| {
                if let Some(links) = &mut chat.tools.links
                    && links.input == field
                {
                    links.project = repo;
                    cx.notify();
                }
            });
        })
        .detach();
        self.tools.activate(Tool::Links);
        self.focus(window, cx);
        cx.notify();
    }

    fn add_link(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(links) = &mut self.tools.links else {
            return;
        };
        let field = links.input.clone();
        let input = field.read(cx).value();
        let Ok(item) =
            Item::parse(Kind::Pull, &input).or_else(|_| Item::parse(Kind::Issue, &input))
        else {
            links.note = Some("Paste the full web address of a pull request or issue.".into());
            cx.notify();
            return;
        };
        if self.edit_links(
            Edit::Link {
                kind: item.kind,
                urls: vec![item.url],
            },
            w,
            cx,
        ) {
            field.update(cx, |input, cx| input.set_value("", w, cx));
        }
    }

    fn edit_links(&mut self, edit: Edit, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tools.active != Some(Tool::Links) {
            return false;
        }
        if let Edit::Watch { url, .. } = &edit
            && !self
                .thread
                .read(|t| t.links().iter().any(|i| i.url == *url && !i.watching()))
        {
            return false;
        }
        let result = self.thread.desk(Action::Links(Box::new(edit)));
        if let Some(links) = &mut self.tools.links {
            links.confirm = None;
            links.note = match &result {
                Ok(_) => None,
                Err(Refusal::Failed(reason)) => Some(reason.clone()),
                Err(_) => Some("Reopen this thread to change its links.".into()),
            };
        }
        self.hear(w, cx);
        cx.notify();
        result.is_ok()
    }

    pub(super) fn linked_items(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let links = self.tools.links.as_ref()?;
        let (items, allowed) = self.thread.read(|t| {
            (
                t.links().to_vec(),
                t.open() && t.record().delegation().is_none() && t.record().board_agent().is_none(),
            )
        });
        let mut list =
            div()
                .id("linked-items")
                .debug_selector(|| "linked-items".into())
                .size_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .px(px(16.))
                .py(px(14.))
                .gap(px(12.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::STRONG)
                        .child("Linked items"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(
                            Input::new(&links.input).aria_label("Pull request or issue URL"),
                        ))
                        .child(
                            button("add-link", "Link")
                                .main()
                                .acts_on(links.input.entity_id())
                                .on_click(cx.listener(|this, _, w, cx| this.add_link(w, cx))),
                        ),
                )
                .children(
                    links
                        .note
                        .as_ref()
                        .map(|note| div().text_color(ui::WARNING).child(note.clone())),
                );
        if items.is_empty() {
            list=list.child(div().text_color(ui::MUTED).child("Keep pull requests and issues with this thread. Link a pull request from this project to watch its checks and reviews."));
        }
        for (index, item) in items.into_iter().enumerate() {
            let url = item.url.clone();
            let Ok(parsed) = Item::parse(item.kind, &url) else {
                continue;
            };
            if parsed.url != url {
                continue;
            }
            let title = format!("{} #{}", item.repository, item.number);
            let kind = if item.kind == Kind::Issue {
                "Issue"
            } else {
                "Pull request"
            };
            let status = match &item.status {
                Some(pr) if pr.stage == Stage::Merged => "Merged",
                Some(pr) if pr.stage == Stage::Closed => "Closed",
                Some(pr) if pr.mergeable == Some(false) => "Merge conflict",
                Some(pr) if pr.in_merge_queue => "In merge queue",
                Some(pr) => match pr.checks {
                    Checks::Running => "Checks running",
                    Checks::Passed => "Checks passed",
                    Checks::Failed(_) => "Checks need attention",
                    Checks::None => "No checks",
                },
                _ => kind,
            };
            let caption = if item.watching() {
                format!(
                    "{status} · Watching until {}",
                    if item.until_merged() {
                        "merge"
                    } else {
                        "checks finish"
                    }
                )
            } else {
                status.to_owned()
            };
            let mut row = div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(7.))
                .p(px(12.))
                .border_1()
                .border_color(ui::BORDER)
                .rounded(px(9.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            button(("open-link", index), "Open in browser")
                                .quiet()
                                .small()
                                .icon(glyph::AWAY)
                                .tip(url.clone())
                                .acts_on(url.clone())
                                .on_click(|url, _, cx| cx.open_url(url)),
                        )
                        .child(
                            button(("copy-link", index), "Copy URL")
                                .quiet()
                                .small()
                                .icon(glyph::COPY)
                                .acts_on(url.clone())
                                .on_click(|url, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))
                                }),
                        ),
                )
                .child(div().text_color(ui::MUTED).child(caption));
            let mut actions = div().flex().items_center().flex_wrap().gap(px(6.));
            if item.watching() {
                actions = actions.child(
                    button(("unwatch-link", index), "Unwatch")
                        .small()
                        .acts_on(url.clone())
                        .on_click(cx.listener(|this, url: &String, w, cx| {
                            this.edit_links(Edit::Unwatch { url: url.clone() }, w, cx);
                        })),
                );
            } else if allowed
                && links
                    .project
                    .as_ref()
                    .is_some_and(|repo| item.in_project(repo))
            {
                if links.confirm.as_deref() == Some(&url) {
                    row=row.child(div().text_color(ui::MUTED).child("Check every two minutes. New feedback or check results can start an agent turn. Keep this thread working until…"));
                    for (id, title, merged) in [
                        ("watch-checks", "Checks finish", false),
                        ("watch-merged", "Merge or close", true),
                    ] {
                        actions = actions.child(
                            button((id, index), title)
                                .small()
                                .acts_on(url.clone())
                                .on_click(cx.listener(move |this, url: &String, w, cx| {
                                    this.edit_links(
                                        Edit::Watch {
                                            url: url.clone(),
                                            until_merged: Some(merged),
                                        },
                                        w,
                                        cx,
                                    );
                                })),
                        );
                    }
                    actions = actions.child(
                        button(("cancel-watch", index), "Cancel")
                            .quiet()
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(links) = &mut this.tools.links {
                                    links.confirm = None;
                                }
                                cx.notify();
                            })),
                    );
                } else {
                    actions = actions.child(
                        button(("watch-link", index), "Watch…")
                            .small()
                            .acts_on(url.clone())
                            .on_click(cx.listener(|this, url: &String, _, cx| {
                                if let Some(links) = &mut this.tools.links {
                                    links.confirm = Some(url.clone());
                                }
                                cx.notify();
                            })),
                    );
                }
            }
            if links.confirm.as_deref() != Some(&url) {
                actions = actions.child(
                    button(("unlink", index), "Unlink")
                        .small()
                        .quiet()
                        .acts_on(url)
                        .on_click(cx.listener(move |this, url: &String, w, cx| {
                            this.edit_links(
                                Edit::Unlink {
                                    kind: item.kind,
                                    urls: vec![url.clone()],
                                },
                                w,
                                cx,
                            );
                        })),
                );
            }
            list = list.child(row.child(actions));
        }
        Some(list)
    }
}
