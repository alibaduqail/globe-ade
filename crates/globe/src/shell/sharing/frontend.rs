//! The owner can put their own web build behind this project's browser links.
//! The host serves it, so pairing, cookies and origin checks stay the same.
use super::{Grant, Panel, Permission, Shell, State, view::detail};
use crate::ui::{self, button, pt};
use gpui::{prelude::*, *};
use std::path::{Path, PathBuf};

const RISK: &str = "Only use code you trust. This page gets all the access you allow for this server and can send what it reads elsewhere. That includes later changes to the folder by agents or other people. Anyone who can reach the server can load the page and its assets, so keep secrets out of the folder.";

/// What the owner picked for one space. An agreement lasts until the window
/// closes and is never saved. A space that is opened again has a new id.
#[derive(Default)]
pub(super) struct Choice {
    trusted: Option<(EntityId, PathBuf)>,
    /// A folder that waits for the owner's agreement, or why it can't be used.
    review: Option<(EntityId, Result<PathBuf, &'static str>)>,
    picking: Option<Task<()>>,
}

impl Choice {
    pub(super) fn trusted(&self, space: EntityId) -> Option<PathBuf> {
        let (at, folder) = self.trusted.as_ref()?;
        (*at == space).then(|| folder.clone())
    }

    fn review(&self, space: EntityId) -> Option<&Result<PathBuf, &'static str>> {
        let (at, review) = self.review.as_ref()?;
        (*at == space).then_some(review)
    }

    /// Forgets a folder that the owner hasn't agreed to.
    pub(super) fn abandon(&mut self) {
        self.review = None;
        self.picking = None;
    }
}

/// Finds mistakes before the owner is asked to trust the folder. The host
/// checks it again when it opens it.
fn inspect(picked: &Path, profile: Option<&Path>) -> Result<PathBuf, &'static str> {
    let folder = picked
        .canonicalize()
        .map_err(|_| "Globe can’t open that folder.")?;
    let entry = |name: &str| folder.join(name).symlink_metadata();
    if !entry("index.html").is_ok_and(|entry| entry.is_file())
        || !entry("assets").is_ok_and(|entry| entry.is_dir())
    {
        return Err("Choose the build folder that contains index.html and an assets folder.");
    }
    if let Some(profile) = profile.and_then(|path| path.canonicalize().ok())
        && (folder.starts_with(&profile) || profile.starts_with(&folder))
    {
        return Err("Choose a folder separate from Globe’s own data.");
    }
    Ok(folder)
}

impl Shell {
    fn frontend_draft(&self, shown: &Grant) -> bool {
        self.panel == Some(Panel::LocalServer) && self.share_draft().as_ref() == Some(shown)
    }

    fn pick_frontend(&mut self, shown: &Grant, cx: &mut Context<Self>) {
        if !self.frontend_draft(shown) || self.sharing.frontend.picking.is_some() {
            return;
        }
        let space = shown.space;
        let profile = shown.host.as_ref().map(|(data, _)| data.clone());
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Review folder".into()),
        });
        self.sharing.frontend.review = None;
        self.sharing.frontend.picking = Some(cx.spawn(async move |this, cx| {
            let review = match picked.await {
                Ok(Ok(Some(paths))) => Some(
                    cx.background_spawn(async move {
                        let path = paths.first().ok_or("Choose a local folder.")?;
                        inspect(path, profile.as_deref())
                    })
                    .await,
                ),
                Ok(Err(_)) => Some(Err("Could not open the folder picker.")),
                _ => None,
            };
            let _ = this.update(cx, |shell, cx| {
                shell.sharing.frontend.picking = None;
                shell.sharing.frontend.review = review.map(|review| (space, review));
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn trust_frontend(&mut self, shown: &Grant, folder: &Path, cx: &mut Context<Self>) {
        let reviewed = self.sharing.frontend.review(shown.space);
        if reviewed.is_some_and(|review| review.as_deref() == Ok(folder))
            && !shown.extras.contains(&Permission::EditIssues)
        {
            self.set_frontend(shown, Some(folder.to_owned()), cx);
        }
    }

    fn set_frontend(&mut self, shown: &Grant, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        if !self.frontend_draft(shown) {
            return;
        }
        self.sharing.frontend = Choice {
            trusted: folder.map(|folder| (shown.space, folder)),
            ..Choice::default()
        };
        if matches!(self.sharing.state, State::Failed(..)) {
            self.sharing.state = State::Off;
        }
        cx.notify();
    }

    pub(super) fn frontend_section(
        &self,
        grant: &Grant,
        editable: bool,
        cx: &Context<Self>,
    ) -> Div {
        let path = |folder: &Path| ui::path(folder).replace(['\r', '\n'], " ");
        let current = match &grant.frontend {
            Some(folder) => format!("Custom build in {}", path(folder)),
            None => "app.t3.codes".into(),
        };
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .border_t_1()
            .border_color(ui::BORDER)
            .pt(px(10.))
            .child(div().font_weight(FontWeight::MEDIUM).child("Web frontend"))
            .child(
                ui::said(
                    "local-server-frontend",
                    Role::Status,
                    &format!("Browser links open {current}"),
                )
                .child(detail(format!("Browser links open {current}"))),
            );
        if grant.frontend.is_some() {
            section = section.child(detail(RISK).text_color(ui::WARNING));
        }
        if !editable {
            return section;
        }
        let choice = &self.sharing.frontend;
        match choice.review(grant.space) {
            Some(Err(why)) => section = section.child(detail(*why).text_color(ui::DANGER)),
            Some(Ok(folder)) => {
                return section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .p(px(12.))
                        .rounded(px(9.))
                        .bg(ui::RAISED)
                        .child(
                            div()
                                .font_family(ui::code(cx))
                                .text_size(pt(13.))
                                .child(path(folder)),
                        )
                        .when(grant.frontend.is_none(), |card| {
                            card.child(detail(RISK).text_color(ui::WARNING))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(
                                    button("local-server-frontend-trust", "Trust and use")
                                        .name(format!("Trust and use {}", path(folder)))
                                        .when(grant.extras.contains(&Permission::EditIssues), |b| {
                                            b.off("Turn off Edit project issues first.")
                                        })
                                        .acts_on((grant.clone(), folder.clone()))
                                        .on_click(cx.listener(
                                            |shell, (shown, folder): &(Grant, PathBuf), _, cx| {
                                                shell.trust_frontend(shown, folder, cx)
                                            },
                                        )),
                                )
                                .child(
                                    button("local-server-frontend-cancel", "Cancel")
                                        .quiet()
                                        .acts_on(grant.clone())
                                        .on_click(cx.listener(|shell, shown, _, cx| {
                                            if shell.frontend_draft(shown) {
                                                shell.sharing.frontend.abandon();
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                );
            }
            None => {}
        }
        section.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button("local-server-frontend-choose", "Choose build folder…")
                        .when(choice.picking.is_some(), |b| {
                            b.off("Choose a folder in the open window.")
                        })
                        .acts_on(grant.clone())
                        .on_click(
                            cx.listener(|shell, shown, _, cx| shell.pick_frontend(shown, cx)),
                        ),
                )
                .when(grant.frontend.is_some(), |row| {
                    row.child(
                        button("local-server-frontend-restore", "Use app.t3.codes")
                            .acts_on(grant.clone())
                            .on_click(cx.listener(|shell, shown, _, cx| {
                                shell.set_frontend(shown, None, cx)
                            })),
                    )
                }),
        )
    }
}
