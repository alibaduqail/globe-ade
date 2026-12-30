use super::{GitHub, column, details::Update, row};
use crate::ui::{self, button};
use globe_core::git::github::{Mutation, Pull, Reader};
use gpui::{prelude::*, *};
use std::sync::Arc;

pub(super) struct Log {
    job: u64,
    text: Option<Result<(String, bool), String>>,
}

impl GitHub {
    fn show_log(&mut self, job: u64, cx: &mut Context<Self>) {
        if self.log.as_ref().is_some_and(|log| log.job == job) {
            self.log = None;
            cx.notify();
            return;
        }
        if self.loading
            || self.publishing
            || self.log.as_ref().is_some_and(|log| log.text.is_none())
        {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        self.log = Some(Log { job, text: None });
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let reviewed = snapshot.clone();
            let result = cx
                .background_spawn(async move {
                    let reader = Reader::open(&target, Some(&reviewed.repo))?;
                    let log = reader.reviewed(&reviewed)?.job_log(job)?;
                    reader.reviewed(&reviewed)?;
                    Ok::<_, String>(globe_engine::engine::cli::forge::log_preview(&log))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(s, &snapshot))
                    && let Some(log) = view.log.as_mut().filter(|l| l.job == job)
                {
                    log.text = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn checks(&self, pr: &Pull, cx: &mut Context<Self>) -> Div {
        let mut view = column();
        if pr.checks.is_empty() {
            return view.child("No checks reported.");
        }
        for (i, check) in pr.checks.iter().enumerate() {
            let color = match check.state.as_str() {
                "SUCCESS" | "PASS" | "PASSED" => ui::GOOD,
                "FAILURE" | "FAIL" | "FAILED" | "TIMED_OUT" | "ERROR" => ui::DANGER,
                _ => ui::WARNING,
            };
            let title = row()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(check.name.clone()),
                )
                .child(
                    div()
                        .text_color(color)
                        .child(check.state.replace('_', " ").to_lowercase()),
                );
            let mut card = column()
                .gap(px(6.))
                .rounded(px(8.))
                .p(px(10.))
                .bg(ui::RAISED)
                .child(title);
            let mut controls = row().flex_wrap();
            if let Some(url) = check
                .url
                .as_ref()
                .filter(|s| s.starts_with("https://github.com/"))
            {
                controls = controls.child(
                    button(("pr-check", i), "Open on GitHub")
                        .small()
                        .acts_on(url.clone())
                        .on_click(|url: &String, _, cx| cx.open_url(url)),
                );
            }
            if let Some(job) = check.job {
                let log = self.log.as_ref().filter(|l| l.job == job);
                controls = controls.child(
                    button(
                        ("pr-log", i),
                        if log.is_some() {
                            "Close log"
                        } else {
                            "View log"
                        },
                    )
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(move |view, _, _, cx| view.show_log(job, cx))),
                );
                if pr.open()
                    && !matches!(
                        check.state.as_str(),
                        "IN_PROGRESS" | "QUEUED" | "WAITING" | "PENDING" | "REQUESTED"
                    )
                {
                    let name = check.name.clone();
                    controls=controls.child(button(("pr-rerun",i),"Rerun").small().acts_on(self.shown()).on_click(cx.listener(move|view,_,_,cx|{
                        view.propose_update(Update{
                            label:"Rerun check",detail:format!("{name} · GitHub Actions job {job}\nGitHub may also rerun dependent jobs."),
                            change:Mutation::Rerun(vec![job]),
                        },cx);
                    })));
                }
                card = card.child(controls);
                if let Some(log) = log {
                    card = card.child(log.render(cx));
                }
            } else if check
                .url
                .as_ref()
                .is_some_and(|s| s.starts_with("https://github.com/"))
            {
                card = card.child(controls);
            }
            view = view.child(card);
        }
        view
    }
}

impl Log {
    fn render(&self, cx: &Context<GitHub>) -> Div {
        let view = column().gap(px(6.));
        let (content, truncated) = match self.text.as_ref() {
            None => return view.child("Loading GitHub Actions log…"),
            Some(Err(error)) => {
                return view.child(div().text_color(ui::DANGER).child(error.clone()));
            }
            Some(Ok(log)) => log,
        };
        view.child(
            row()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(ui::MUTED)
                        .child(if *truncated {
                            "Log excerpt · up to 200 lines"
                        } else {
                            "Job log"
                        }),
                )
                .child(
                    button("pr-log-copy", "Copy log")
                        .small()
                        .acts_on(content.clone())
                        .on_click(|value: &String, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()))
                        }),
                ),
        )
        .child(
            div()
                .id("pr-log-view")
                .max_h(px(226.))
                .overflow_y_scroll()
                .child(
                    div()
                        .font_family(ui::code(cx))
                        .text_size(px(11.))
                        .child(content.clone()),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Log;
    use crate::github::{
        Publication,
        tests::{click, panel},
    };
    use globe_core::git::github::Mutation;
    use gpui::TestAppContext;

    #[gpui::test]
    fn displayed_ci_logs_can_be_copied_and_a_rerun_stops_at_the_exact_job(cx: &mut TestAppContext) {
        let (view, w) = panel(cx, true);
        view.update(w, |view, cx| {
            view.log = Some(Log {
                job: 123,
                text: Some(Ok(("failed unit test".into(), true))),
            });
            cx.notify();
        });
        w.run_until_parked();
        click(w, "pr-checks");
        click(w, "pr-log-copy");
        assert_eq!(
            w.read_from_clipboard().unwrap().text().as_deref(),
            Some("failed unit test")
        );
        click(w, "pr-log-0");
        assert!(w.debug_bounds("pr-log-copy").is_none());
        click(w, "pr-rerun-0");
        view.read_with(w, |view, _| {
            assert!(!view.publishing);
            let Some(Publication::Update(update)) = view.review.as_ref() else {
                panic!("no confirmation")
            };
            assert!(matches!(&update.change,Mutation::Rerun(jobs) if jobs==&[123]));
            assert!(update.detail.contains("Build"));
        });
        click(w, "pr-edit");
        assert!(w.debug_bounds("pr-rerun-0").is_some());
    }
}
