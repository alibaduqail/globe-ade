use super::{GitHub, Serial, Tab, column, heading, row, short};
use crate::ui::{self, button};
use globe_core::{git::github::Pull, readable::visible};
use globe_engine::links::{Item, guide::Status};
use gpui::{prelude::*, *};

pub(super) fn tab_title(link: &Item) -> Option<&'static str> {
    Some(match link.guide_status()? {
        Status::Running(_) => "Building guide…",
        Status::Failed { .. } => "Guide failed",
        Status::Ready => "Guide",
    })
}

impl GitHub {
    pub(super) fn guide(&self, pr: &Pull, link: Option<Item>, cx: &mut Context<Self>) -> Div {
        let mut panel = column().debug_selector(|| "pr-review-guide".into());
        let (title, warning) = match link.as_ref().and_then(Item::guide_status) {
            Some(Status::Running(head)) => {
                panel = panel.child(
                    div()
                        .debug_selector(|| "pr-guide-running".into())
                        .child(format!("Building a review guide for {}…", short(head))),
                );
                (
                    "Previous guide",
                    "This guide covers a different head or base. Wait for the new guide before following these references.",
                )
            }
            Some(Status::Failed { head, detail }) => {
                let message = format!(
                    "Couldn’t build the guide for {}. {}",
                    short(head),
                    visible(detail)
                );
                panel = panel.child(
                    div()
                        .debug_selector(|| "pr-guide-failed".into())
                        .text_color(ui::WARNING)
                        .child(message),
                )
                .child("To retry, ask the agent in this thread to rebuild the guide outside Plan mode. Refresh only reloads the PR.");
                (
                    "Previous guide",
                    "This guide covers a different head or base. Diff links are unavailable for this revision.",
                )
            }
            Some(Status::Ready) => (
                "Review guide",
                "The guide and this PR view have different revisions. Refresh the PR. If they still differ, ask the agent in this thread to update the guide.",
            ),
            None => return panel.child("This thread no longer has a guide for this pull request."),
        };
        let Some(guide) = link.and_then(|link| link.guide) else {
            return panel;
        };
        let stale = guide.head != pr.head || guide.base != pr.base_oid;
        let mut panel = panel.child(heading(format!(
            "{title} · {} · {} of {} files",
            short(&guide.head),
            guide.stops.len(),
            guide.total
        )));
        if stale {
            panel = panel.child(div().text_color(ui::WARNING).child(warning));
        }
        for (index, stop) in guide.stops.into_iter().enumerate() {
            let page = stop.page;
            let path = visible(&stop.path).into_owned();
            let view = column()
                .gap(px(5.))
                .child(
                    row()
                        .child(div().flex_1().min_w_0().child(format!(
                            "{}. {}",
                            index + 1,
                            stop.title()
                        )))
                        .when(
                            !stale && (pr.open() || self.browser.selection.is_some()),
                            |r| {
                                r.child(
                                    button(("pr-guide-file", index), "View diff")
                                        .small()
                                        .tip(path.clone())
                                        .acts_on((self.shown(), stop.path.clone()))
                                        .on_click(cx.listener(
                                            move |this,
                                                  (Serial(revision), path): &(Serial, String),
                                                  _,
                                                  cx| {
                                                if this.tab == Tab::Guide
                                                    && *revision == this.revision
                                                {
                                                    this.open_guide_file(page, path, cx);
                                                }
                                            },
                                        )),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .text_color(ui::MUTED)
                        .child(format!("{path} · {}", stop.summary())),
                )
                .child(stop.question());
            panel = panel.child(view);
        }
        panel
    }
}
