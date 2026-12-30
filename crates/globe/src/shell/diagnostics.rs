//! The playbook and every fact sent to an agent are visible in its unsent draft.
use super::Shell;
use crate::{diagnostics::Report, history::Record};
use globe_core::runtime::Permissions;
use gpui::{Context, Window};

impl Shell {
    pub(super) fn diagnostic_report(&self) -> Report {
        Report::desktop(
            self.host.apart(),
            self.host.share_address().is_some(),
            self.engine.working(),
            &self.engine.models(),
        )
    }

    pub(super) fn triage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_view().is_some() {
            self.switch_environment(window, cx);
            if self.server_view().is_some() {
                return;
            }
        }
        let mut draft = Record::new(Default::default());
        draft.title = "Triage an issue".into();
        draft.draft = self.diagnostic_report().draft();
        draft.permissions = Permissions::Manual;
        self.new_scratch_with(Some(draft), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use crate::shell::tests::first_run::launch;
    use gpui::TestAppContext;

    #[gpui::test]
    fn triage_opens_an_editable_local_draft_without_sending(cx: &mut TestAppContext) {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path().canonicalize().unwrap();
        cx.update(crate::initialize);
        let (shell, w) = launch(cx, root.join("spaces.json"));
        w.update(|window, cx| shell.update(cx, |s, cx| s.triage(window, cx)));
        w.run_until_parked();
        let chat = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
        chat.read_with(w, |chat, cx| {
            let text = chat.stash_draft(cx).unwrap().text;
            assert!(text.contains("Local host") && text.contains("ask before posting"));
            assert!(!text.contains(root.to_str().unwrap()));
            assert!(!chat.summary().at_work);
            assert_eq!(
                chat.working_directory().parent(),
                Some(root.join("scratch").as_path())
            );
        });
        assert!(w.debug_bounds("composer").is_some());
    }
}
