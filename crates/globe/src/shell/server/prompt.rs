//! Only already-connected environments participate. Reviewing a link never
//! authenticates, changes a subscription or edits a server-side record.
use super::{Server, Shell, Target, environments::Navigate, inspect::Panel};
use crate::shell::prompt_links::Remote;
use gpui::{App, Context, EntityId, Window};

impl Server {
    pub(super) fn prompt_ready(&self) -> bool {
        self.link.is_some()
            && !self.reconnecting
            && !self.confirming_disconnect
            && !self.choosing_server
            && self.pending.is_none()
            && self.preparing.is_none()
            && self.editor.is_none()
            && self.form.is_none()
            && self.steer.is_none()
            && !self.management.active()
            && self.repository.is_none()
            && !self.uncertain
    }

    fn linked_prompt(
        &self,
        server: EntityId,
        environment: &str,
        thread: &str,
        writing: bool,
        cx: &App,
    ) -> Option<Remote> {
        if self.config.as_ref()?.environment_id != environment
            || !self.prompt_ready()
            || (writing && !self.can_operate())
        {
            return None;
        }
        let summary = self
            .shell
            .as_ref()?
            .threads
            .iter()
            .find(|t| t.id == thread)?;
        self.project(&summary.project_id)
            .filter(|p| p.archived_at.is_none())?;
        let target = Target::Thread(thread.into());
        let (text, attachments) = if !self.can_operate() {
            Default::default()
        } else if self.selected.as_ref() == Some(&target) {
            (
                self.draft.read(cx).value(),
                self.images.len() + self.recovery.len(),
            )
        } else {
            self.drafts
                .get(&super::drafts::Key {
                    project: summary.project_id.clone(),
                    thread: Some(thread.into()),
                })
                .map(|d| (d.text.clone(), d.images.len() + d.recovery.len()))
                .unwrap_or_default()
        };
        Some(Remote {
            server,
            environment: environment.into(),
            thread: thread.into(),
            title: summary.title.clone(),
            text,
            attachments,
        })
    }
}

impl Shell {
    pub(in crate::shell) fn linked_server_thread(
        &self,
        environment: &str,
        thread: &str,
        writing: bool,
        cx: &App,
    ) -> Option<Remote> {
        self.servers
            .view
            .iter()
            .chain(&self.servers.others)
            .find_map(|server| {
                server
                    .read(cx)
                    .linked_prompt(server.entity_id(), environment, thread, writing, cx)
            })
    }

    pub(in crate::shell) fn open_linked_server_thread(
        &mut self,
        shown: &Remote,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .linked_server_thread(&shown.environment, &shown.thread, text.is_some(), cx)
            .as_ref()
            != Some(shown)
        {
            return false;
        }
        let Some(current) = self.servers.view.clone() else {
            return false;
        };
        if current.entity_id() != shown.server {
            if !current.read(cx).prompt_ready() {
                return false;
            }
            self.navigate(current, &Navigate::Switch(shown.server), window, cx);
        } else if self.server_view().is_none() {
            self.switch_environment(window, cx);
        }
        let Some(server) = self.server_view().filter(|s| s.entity_id() == shown.server) else {
            return false;
        };
        server.update(cx, |s, cx| {
            let target = Target::Thread(shown.thread.clone());
            if s.selected.as_ref() != Some(&target) {
                s.select(target.clone(), window, cx);
            }
            if s.selected.as_ref() != Some(&target)
                || s.background
                || s.linked_prompt(
                    shown.server,
                    &shown.environment,
                    &shown.thread,
                    text.is_some(),
                    cx,
                )
                .as_ref()
                    != Some(shown)
            {
                return false;
            }
            if let Some(text) = text {
                s.draft.update(cx, |field, cx| {
                    field.set_value(text.to_owned(), window, cx);
                    field.set_selected_range(text.len()..text.len(), cx);
                });
                s.remember(cx);
            }
            s.choosing_project = false;
            s.picking_model = false;
            s.detach_terminal();
            s.panel = Panel::Conversation;
            s.focus(window, cx);
            cx.notify();
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::shell::{Shell, server::fixture::Fixture};
    use gpui::TestAppContext;

    #[gpui::test]
    fn a_thread_link_edits_only_its_connected_draft_after_confirmation(cx: &mut TestAppContext) {
        let mut app = Fixture::new(cx, true);
        let shell = app.w.update(|w, cx| {
            w.root::<gpui_component::Root>()
                .flatten()
                .unwrap()
                .read(cx)
                .view()
                .clone()
                .downcast::<Shell>()
                .unwrap()
        });
        let open = |app: &mut Fixture<'_>, link: &str| {
            app.w
                .update(|w, cx| shell.update(cx, |s, cx| s.open_prompt_link(link, w, cx)));
            app.w.run_until_parked();
        };
        let draft = |app: &Fixture<'_>| {
            app.server
                .read_with(app.w, |s, cx| s.draft.read(cx).value().to_string())
        };
        open(&mut app, "t3code://threads/wrong/thread?prompt=outside");
        assert!(app.w.debug_bounds("prompt-server").is_none());
        app.click("prompt-cancel");
        assert_eq!(draft(&app), "Remote draft");
        open(
            &mut app,
            "t3code://threads/fixture/thread?prompt=New+text&send=1",
        );
        app.click("prompt-server");
        assert_eq!(draft(&app), "Remote draft");
        app.click("prompt-replace");
        assert_eq!(draft(&app), "New text");
        assert!(app.commands.try_recv().is_err());
    }
}
