use super::{Destination, Panel, Shell, transport, view::detail};
use crate::{
    press::{Fixed, Subject},
    ui::button,
};
use gpui::{prelude::*, *};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

impl Subject for Destination {}

#[derive(Default)]
pub(super) enum Discovery {
    #[default]
    Idle,
    Loading(Arc<AtomicBool>),
    Ready(Destination, Vec<String>),
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if let Self::Loading(cancelled) = self {
            cancelled.store(true, Ordering::Release);
        }
    }
}

impl Shell {
    fn find_ssh_projects(&mut self, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::Ssh) || self.ssh.review.is_some() || self.ssh.starting() {
            return;
        }
        let target = match self.ssh.destination(cx) {
            Ok(target) => target,
            Err(message) => {
                self.ssh.problem = Some(message.into());
                cx.notify();
                return;
            }
        };
        self.ssh.problem = None;
        let cancel = Arc::new(AtomicBool::new(false));
        self.ssh.projects = Discovery::Loading(cancel.clone());
        let program = self.ssh.program();
        let task = cx.background_spawn(async move {
            let paths = transport::projects(&program, &target, &cancel);
            (target, cancel, paths)
        });
        cx.spawn(async move |this, cx| {
            let (target, cancelled, result) = task.await;
            let _ = this.update(cx, |s, cx| {
                if cancelled.load(Ordering::Acquire)
                    || s.panel != Some(Panel::Ssh)
                    || s.ssh.destination(cx).as_ref() != Ok(&target)
                {
                    return;
                }
                s.ssh.projects = match result {
                    Ok(paths) => Discovery::Ready(target, paths),
                    Err(reason) => {
                        s.ssh.problem = Some(reason.into());
                        Discovery::Idle
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_ssh_project(
        &mut self,
        (target, root): &(Destination, String),
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel != Some(Panel::Ssh)
            || self.ssh.destination(cx).as_ref() != Ok(target)
            || !matches!(&self.ssh.projects, Discovery::Ready(known, paths)
                if known == target && paths.contains(root))
        {
            return;
        }
        self.ssh.projects = Discovery::Idle;
        self.ssh
            .project
            .update(cx, |input, cx| input.set_value(root.clone(), w, cx));
        self.ssh.project.focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    pub(super) fn ssh_projects(&self, cx: &Context<Self>) -> Div {
        let area = div().flex().flex_col().gap(px(8.));
        let close = |label| {
            button("ssh-discover-cancel", label)
                .quiet()
                .small()
                .acts_on(Fixed)
                .on_click(cx.listener(|s, _, _, cx| {
                    s.ssh.projects = Discovery::Idle;
                    cx.notify();
                }))
        };
        let (target, projects) = match &self.ssh.projects {
            Discovery::Idle => {
                return area.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            button("ssh-discover", "Find projects")
                                .small()
                                .acts_on(self.ssh.destination(cx).ok())
                                .on_click(cx.listener(|s, _, _, cx| s.find_ssh_projects(cx))),
                        )
                        .child(detail("List project folders on this host over SSH.")),
                );
            }
            Discovery::Loading(_) => {
                return area.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(detail("Looking for projects…"))
                        .child(close("Cancel")),
                );
            }
            Discovery::Ready(target, projects) => (target, projects),
        };
        let filter = self.ssh.project.read(cx).value().trim().to_lowercase();
        let mut rows = div().id("ssh-projects").max_h(px(240.)).overflow_y_scroll();
        let mut matches = 0usize;
        for root in projects
            .iter()
            .filter(|path| path.to_lowercase().contains(&filter))
        {
            if matches < 40 {
                let id = if matches == 0 {
                    ElementId::from("ssh-project-first")
                } else {
                    ("ssh-project", matches).into()
                };
                rows = rows.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .py(px(4.))
                        .child(detail(root.clone()).flex_1().min_w_0())
                        .child(
                            button(id, "Use folder")
                                .name(format!("Use {root}"))
                                .small()
                                .acts_on((target.clone(), root.clone()))
                                .on_click(cx.listener(Self::choose_ssh_project)),
                        ),
                );
            }
            matches += 1;
        }
        let help = match matches {
            _ if projects.is_empty() => {
                "No projects found. Open a folder in Globe on the host first."
            }
            0 => "No matches. Clear the remote project field to see all folders.",
            1..=40 => "Type in Remote project to filter these folders.",
            _ => "Showing the first 40 matches. Type in Remote project to narrow the list.",
        };
        area.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(detail(help).flex_1())
                .child(close("Close")),
        )
        .child(rows)
    }
}
