use super::Shell;
use crate::ui::{self, button};
use globe_core::runtime::suggestions::Mode;
use gpui::{prelude::*, *};
use std::path::{Path, PathBuf};

#[derive(Default, Clone)]
pub(crate) struct Preference {
    root: PathBuf,
    mode: Mode,
    pending: bool,
    failed: bool,
}

impl Global for Preference {}

pub(crate) fn enabled(cx: &App) -> bool {
    cx.try_global::<Preference>()
        .is_none_or(|p| !p.pending && p.mode != Mode::Off)
}

impl Shell {
    pub(super) fn load_suggestions(&mut self, cx: &mut Context<Self>) {
        self.change_suggestions(None, cx);
    }

    fn change_suggestions(&mut self, change: Option<Mode>, cx: &mut Context<Self>) {
        let Some(root) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            return;
        };
        if cx
            .try_global::<Preference>()
            .is_some_and(|p| p.root == root && p.pending)
        {
            return;
        }
        cx.set_global(Preference {
            root: root.clone(),
            pending: true,
            ..Default::default()
        });
        cx.notify();
        let job = cx.background_spawn(async move {
            let failed = change.is_some_and(|mode| mode.save(&root).is_err());
            Preference {
                mode: Mode::read(&root),
                root,
                pending: false,
                failed,
            }
        });
        cx.spawn(async move |this, cx| {
            let state = job.await;
            let _ = this.update(cx, |_, cx| {
                if cx
                    .try_global::<Preference>()
                    .is_some_and(|p| p.root == state.root)
                {
                    cx.set_global(state);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn suggestions_settings(&self, cx: &mut Context<Self>) -> Div {
        let state = cx.try_global::<Preference>().cloned().unwrap_or_default();
        let local = self.preferences.as_deref().and_then(Path::parent) == Some(&state.root);
        let mut options = div().flex().flex_wrap().items_center().gap(px(6.));
        for (name, title, mode) in [
            ("suggestions-off", "Off", Mode::Off),
            ("suggestions-provider", "Provider only", Mode::Provider),
            (
                "suggestions-generate",
                "Allow extra requests",
                Mode::Generate,
            ),
        ] {
            options = options.child(
                button(name, title)
                    .small()
                    .selected(local && !state.pending && state.mode == mode)
                    .when(!local || state.pending, |b| {
                        b.off("Wait for local settings to load.")
                    })
                    .acts_on((state.root.clone(), name))
                    .on_click(
                        cx.listener(move |s, (root, _): &(PathBuf, &'static str), _, cx| {
                            if s.preferences.as_deref().and_then(Path::parent)
                                == Some(root.as_path())
                            {
                                s.change_suggestions(Some(mode), cx);
                            }
                        }),
                    ),
            );
        }
        div().flex().flex_col().w_full().min_w_0().gap(px(8.))
            .text_size(ui::pt(13.)).text_color(ui::TEXT)
            .child("Suggest next prompt")
            .child(div().text_color(ui::MUTED).child(
                "Use suggestions included with ACP replies, or allow Codex and Claude to predict your next message with a separate request. Extra requests count toward your plan and may cost money. Predictions never run tools."
            ))
            .child(options)
            .when(state.failed, |d| d.child(div().text_color(ui::DANGER).child(
                "Couldn’t save the change. The previous setting still applies."
            )))
    }
}

#[cfg(test)]
mod tests {
    use super::Mode;
    use crate::shell::{
        settings::Panel,
        tests::{click, setup},
    };
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn provider_predictions_default_to_passive_and_sampling_can_be_revoked(
        cx: &mut TestAppContext,
    ) {
        let profile = tempfile::tempdir().unwrap();
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1350.), px(1080.)));
        w.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.preferences = Some(profile.path().join("spaces.json"));
                shell.load_suggestions(cx);
                shell.open_panel(Panel::Chat, window, cx);
            })
        });
        w.run_until_parked();
        assert_eq!(Mode::read(profile.path()), Mode::Provider);
        for (button, mode) in [
            ("suggestions-generate", Mode::Generate),
            ("suggestions-off", Mode::Off),
            ("suggestions-provider", Mode::Provider),
        ] {
            click(w, button);
            w.run_until_parked();
            assert_eq!(Mode::read(profile.path()), mode);
            shell.read_with(w, |_, cx| assert_eq!(super::enabled(cx), mode != Mode::Off));
        }
    }
}
