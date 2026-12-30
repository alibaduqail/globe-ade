use super::Shell;
use crate::{chat::Chat, history::Visibility, shell::Origin, ui};
use globe_core::git::{Workspace, github};
use gpui::{prelude::*, *};
use std::path::PathBuf;

fn matching_project(projects: &[(EntityId, PathBuf)], repo: &str) -> Option<(EntityId, Workspace)> {
    let mut matches = projects.iter().filter(|(_, root)| {
        root.join(".git").exists()
            && github::origin_name(root).is_ok_and(|name| name.eq_ignore_ascii_case(repo))
    });
    let (id, root) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((*id, Workspace::repository(root).ok()?))
}

impl Shell {
    fn pull_projects(&self) -> Vec<(EntityId, PathBuf)> {
        self.spaces
            .iter()
            .filter(|space| space.origin == Origin::Project)
            .map(|space| (space.id(), space.project.root.clone()))
            .collect()
    }

    fn pull_chat(&self, id: EntityId, cx: &App) -> Option<Entity<Chat>> {
        if self.welcome.is_some() || self.server_view().is_some() {
            return None;
        }
        let space = &self.spaces[self.find(id)?];
        let chat = space.threads.get(space.selected)?;
        if self.popped(chat) || chat.read(cx).summary().visibility == Visibility::Archived {
            return None;
        }
        Some(chat.clone())
    }

    pub(super) fn lookup_desktop_pull(
        &mut self,
        pull: (String, u64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let projects = self.pull_projects();
        let active = self.open_now();
        self.browser.pull_lookup = Some(cx.spawn_in(window, async move |this, cx| {
            let (projects, pull, target) = cx
                .background_spawn(async move {
                    let target = matching_project(&projects, &pull.0);
                    (projects, pull, target)
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.browser.pull_lookup = None;
                if !shell.desktop_urls_ready(cx) {
                    return;
                }
                if let Some((id, workspace)) = target
                    && shell.pull_request_links_open_in_app
                    && shell.browser.desktop_urls.len() == 1
                    && shell.open_now() == active
                    && shell.pull_projects() == projects
                    && let Some(chat) = shell.pull_chat(id, cx)
                    && chat
                        .update(cx, |chat, cx| {
                            chat.repository_pull_request(workspace, Some(pull), window, cx)
                        })
                        .is_ok()
                {
                    shell.browser.desktop_urls.clear();
                    shell.open_thread(&chat, window, cx);
                } else {
                    shell.open_desktop_pages(window, cx);
                }
            });
        }));
    }

    pub(in crate::shell) fn github_link_setting(&self, cx: &mut Context<Self>) -> Div {
        let title = "Open pull requests in Globe ADE";
        let on = self.pull_request_links_open_in_app;
        div()
            .mt(px(16.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_size(px(13.)).text_color(ui::MUTED).child(
                        if cfg!(target_os = "linux") {
                            "When you open GitHub links with Globe, pull requests for open projects go to review."
                        } else {
                            "When Globe is your default browser, GitHub links for open projects go to pull request review."
                        },
                    )),
            )
            .child(
                ui::switch("github-pull-links", title, on)
                    .acts_on(if on { "turn off" } else { "turn on" })
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.pull_request_links_open_in_app = !on;
                        shell.save();
                        cx.notify();
                    })),
            )
    }
}
