use super::{GitHub, column, heading, row, short};
use crate::ui::{self, button};
use globe_core::git::github::{Mutation, Pull, Reader, Snapshot, Stage};
use gpui::{prelude::*, *};

impl GitHub {
    pub(super) fn review_stack(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.publishing || self.review.is_some() || self.editor.is_some() {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let Some(pr) = snapshot.pr.as_ref().filter(|p| p.access.can_stack) else {
            return;
        };
        let base = pr.base.clone();
        let target = self.target.clone();
        self.loading = true;
        self.error = None;
        self.revision += 1;
        cx.spawn(async move |this, cx| {
            let shown = snapshot.clone();
            let result = cx
                .background_spawn(async move {
                    Reader::open(&target, Some(&snapshot.repo))?.stack_join(&snapshot, &base)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.loading = false;
                if view
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| std::sync::Arc::ptr_eq(s, &shown))
                {
                    match result {
                        Ok(join) => view.propose_update(
                            super::details::Update {
                                label: "Join stack",
                                detail: join.description(),
                                change: Mutation::Join(Box::new(join)),
                            },
                            cx,
                        ),
                        Err(error) => view.error = Some(error),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn stack(&self, snapshot: &Snapshot, pr: &Pull, cx: &mut Context<Self>) -> Div {
        let Some(stack) = &pr.access.merge.stack else {
            return column();
        };
        let mut list = column()
            .child(heading(format!(
                "Stack #{} into {}",
                stack.number, stack.base
            )))
            .child(div().text_color(ui::MUTED).child(format!(
                "Layer {} of {} · bottom to top",
                stack.position,
                stack.layers.len()
            )));
        for (i, layer) in stack.layers.iter().enumerate() {
            let number = layer.number;
            let current = number == pr.number;
            let repository = snapshot.repo.clone();
            let state = match layer.stage {
                Stage::Merged => "Merged",
                Stage::Closed => "Closed",
                Stage::Draft => "Draft",
                Stage::Open if layer.ready => "Ready",
                Stage::Open => "Open",
            };
            list = list.child(
                column()
                    .bg(ui::RAISED)
                    .p(px(9.))
                    .gap(px(4.))
                    .rounded(px(8.))
                    .child(
                        row()
                            .child(
                                button(("pr-layer", i), format!("#{number}"))
                                    .selected(current)
                                    .small()
                                    .tip(if current {
                                        "Current pull request"
                                    } else {
                                        "Open this pull request"
                                    })
                                    .acts_on(self.shown())
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if !current {
                                            view.select(Some((repository.clone(), number)), cx);
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .child(layer.title.clone()),
                            ),
                    )
                    .child(
                        row()
                            .text_color(ui::MUTED)
                            .child(state)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(layer.branch.clone()),
                            )
                            .child(short(&layer.head).to_owned()),
                    ),
            );
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use crate::github::{
        Publication,
        tests::{click, panel},
    };
    use globe_core::git::github::{Action, Merge, MergePlan, Stack};
    use gpui::{TestAppContext, px, size};
    use serde_json::json;
    use std::sync::Arc;

    #[gpui::test]
    fn stack_navigation_preserves_drafts_and_automatic_merges_wait_for_confirmation(
        cx: &mut TestAppContext,
    ) {
        let (view, w) = panel(cx, true);
        let layer = |number: u64, branch: &str, base: &str, head: &str, oid: &str| {
            json!({
                "id":format!("PR_{number}"),"number":number,"title":branch,"headRefName":branch,"baseRefName":base,
                "headRefOid":head.repeat(40),"baseRefOid":oid.repeat(40),"state":"OPEN","isDraft":false,
                "repository":{"nameWithOwner":"example/app"},"isInMergeQueue":false,"isMergeQueueEnabled":false
            })
        };
        let mut selected = layer(42, "sidebar", "layout", "b", "c");
        selected["stack"] = json!({"number":5,"id":"S_5","size":2,"baseRefName":"main",
        "entries":{"pageInfo":{"hasNextPage":false},"nodes":[
            {"position":1,"pullRequest":layer(38,"layout","main","c","d")},
            {"position":2,"pullRequest":selected}
        ]}});
        view.update(w, |view, cx| {
            let pr = Arc::make_mut(view.snapshot.as_mut().unwrap())
                .pr
                .as_mut()
                .unwrap();
            pr.base = "layout".into();
            pr.access.merge.stack = Stack::read(&selected, "example/app");
            pr.access.merge.plans = vec![MergePlan::AutoStack(Merge::Squash)];
            cx.notify();
        });
        w.simulate_resize(size(px(430.), px(890.)));
        w.run_until_parked();
        click(w, "pr-comment");
        w.simulate_input("Keep this draft");
        click(w, "pr-stack");
        click(w, "pr-layer-0");
        view.read_with(w, |view, cx| {
            assert!(view.error.is_some());
            assert_eq!(view.comment.read(cx).value().as_ref(), "Keep this draft");
        });
        click(w, "pr-actions");
        click(w, "pr-stack-auto-squash");
        view.read_with(w, |view, _| {
            assert!(matches!(
                view.review,
                Some(Publication::Change(Action::Merge(MergePlan::AutoStack(
                    Merge::Squash
                ))))
            ));
            assert!(!view.publishing);
        });
        assert!(w.debug_bounds("pr-confirm").is_some());
        click(w, "pr-edit");
        assert!(w.debug_bounds("pr-stack-auto-squash").is_some());
    }
}
