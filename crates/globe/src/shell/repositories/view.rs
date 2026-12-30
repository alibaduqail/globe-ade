use super::*;

pub(super) fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(7.))
}

pub(super) fn column() -> Div {
    div().w_full().flex().flex_col().gap(px(10.))
}

pub(super) fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(ui::MUTED)
        .child(text.into())
}

pub(super) fn path_label(path: &Path) -> String {
    visible(&ui::path(path)).into_owned()
}

fn summary(status: &RepositoryStatus) -> String {
    let branch = status
        .branch
        .as_deref()
        .map_or_else(|| "Detached HEAD".into(), |s| visible(s).into_owned());
    let mut info = vec![branch];
    if status.head.is_none() {
        info.push("No commits".into());
    }
    for (count, label) in [
        (status.conflicts, "in conflict"),
        (status.staged, "staged"),
        (status.modified, "modified"),
        (status.untracked, "untracked"),
    ] {
        if count > 0 {
            info.push(format!("{count} {label}"));
        }
    }
    if info.len() == 1 {
        info.push("Clean".into());
    }
    info.join(" · ")
}

impl Shell {
    pub(in crate::shell) fn repository_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.repositories;
        let revision = Serial(state.revision);
        if let Some(actions) = &state.actions
            && self.repositories_current(revision, cx)
        {
            return self.action_settings(actions, cx);
        }
        if state.worktrees && self.repositories_current(revision, cx) {
            return self.worktree_settings(revision, cx);
        }
        if let Some(choices) = &state.nested
            && self.repositories_current(revision, cx)
        {
            return self.nested_view(choices, revision, cx);
        }
        let local = matches!(&state.subject, Some((_, Workspace::Project(_))));
        let mut view = column().gap(px(15.)).child(
            row()
                .justify_between()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .min_w_0()
                        .truncate()
                        .child(self.spaces[self.active].project.name()),
                )
                .child(
                    row()
                        .when(state.subject.is_some(), |bar| {
                            bar.child(
                                button("repo-worktree-settings", "Worktree settings…")
                                    .small()
                                    .when(state.switching, |b| b.off("Switching branches…"))
                                    .acts_on(revision)
                                    .on_click(cx.listener(|s, rev, _, cx| {
                                        if s.repositories_current(*rev, cx) {
                                            s.repositories.worktrees = true;
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                button("repo-manage-actions", "Manage actions…")
                                    .small()
                                    .when(state.switching, |b| b.off("Switching branches…"))
                                    .acts_on(revision)
                                    .on_click(cx.listener(|s, rev, _, cx| {
                                        if s.repositories_current(*rev, cx) {
                                            s.repositories.actions = Some(Default::default());
                                            s.repositories.error = None;
                                            cx.notify();
                                        }
                                    })),
                            )
                        })
                        .when(local, |bar| {
                            bar.child(
                                button("repo-add", "Add folder…")
                                    .small()
                                    .acts_on(revision)
                                    .on_click(cx.listener(|s, rev, _, cx| {
                                        if s.repositories_current(*rev, cx) {
                                            s.pick_repository(false, cx);
                                        }
                                    })),
                            )
                            .child(
                                button("repo-import", "Import workspace…")
                                    .small()
                                    .acts_on(revision)
                                    .on_click(cx.listener(|s, rev, _, cx| {
                                        if s.repositories_current(*rev, cx) {
                                            s.pick_repository(true, cx);
                                        }
                                    })),
                            )
                        })
                        .when(
                            matches!(&state.subject, Some((_, Workspace::Worktree(_)))),
                            |bar| {
                                bar.child(
                                    button("repo-other", "Other repositories…")
                                        .small()
                                        .when(state.switching || state.reading.is_some(), |b| {
                                            b.off("Wait for the current operation")
                                        })
                                        .acts_on(revision)
                                        .on_click(cx.listener(|s, rev, _, cx| {
                                            s.other_repositories(*rev, cx);
                                        })),
                                )
                            },
                        )
                        .child(
                            button("repo-refresh", "Refresh")
                                .small()
                                .when(state.reading.is_some(), |b| b.off("Reading repositories…"))
                                .acts_on(Fixed)
                                .on_click(cx.listener(|s, _, _, cx| s.open_repositories(cx))),
                        ),
                ),
        );
        if let Some(reason) = &state.error {
            view = view.child(hint(visible(reason).into_owned()).text_color(ui::DANGER));
        }
        if state.outdated {
            view = view.child(hint(
                "The folders or t3.json changed. Refresh to update this list.",
            ));
        }
        if state.subject.is_none() {
            return view;
        }
        if !self.repositories_current(revision, cx) {
            return view.child(hint(
                "The selected thread changed. Refresh to see its repositories.",
            ));
        }
        let Some(list) = &state.listing else {
            return view.when(state.reading.is_some(), |view| {
                view.child(hint("Reading repositories…"))
            });
        };
        if !state.suggestions.is_empty() {
            view = view.child(column()
                .child(row().justify_between()
                    .child("Folders from workspace")
                    .child(button("repo-import-dismiss", "Done").small().quiet()
                        .acts_on(revision).on_click(cx.listener(|s, _, _, cx| {
                            s.repositories.suggestions.clear();
                            cx.notify();
                        }))))
                .child(hint("Review each path before adding it. Only folders you add will be inspected."))
                .children(state.suggestions.iter().enumerate().map(|(index, path)| {
                    row().child(div().flex_1().min_w_0().whitespace_normal().child(path_label(path)))
                        .child(button(("repo-import-add", index), "Add").small()
                            .acts_on((path.clone(), revision))
                            .on_click(cx.listener(|s, (path, rev): &(PathBuf, Serial), _, cx| {
                                s.approve_suggestion(path.clone(), *rev, cx);
                            })))
                })));
        }
        view = view.child(hint(if local {
            "Globe looks two levels deep and stops at each repository. Added folders stay on this computer. Removing a folder leaves its files in place."
        } else {
            "Only this thread’s checkouts appear here. Before the first message, Other repositories can also add a private checkout of a folder tracked in a local thread."
        }));
        if !list
            .entries
            .iter()
            .any(|entry| matches!(entry.source, Source::Project | Source::Worktree))
        {
            view = view.child(
                row().child(
                    button("project-actions", "Actions in project folder")
                        .small()
                        .acts_on(revision)
                        .on_click(cx.listener(|s, rev, w, cx| s.project_actions(*rev, w, cx))),
                ),
            );
        }
        match &list.project {
            Err(reason) => {
                view = view.child(hint(format!("t3.json · {reason}")).text_color(ui::DANGER))
            }
            Ok(file) if !file.ignore_repositories.is_empty() => {
                view = view.child(hint(format!(
                    "Ignored in t3.json · {}",
                    file.ignore_repositories
                        .iter()
                        .map(|p| if p.as_os_str().is_empty() {
                            ".".to_string()
                        } else {
                            path_label(p)
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            _ => {}
        }
        if list.truncated {
            view = view.child(hint(
                "Some folders were omitted. Add a repository explicitly to include it.",
            ));
        }
        if list.entries.is_empty() {
            view = view.child(hint(
                "No Git repositories found. Add a folder or refresh after cloning one.",
            ));
        }
        view.children(
            list.entries
                .iter()
                .enumerate()
                .map(|(index, entry)| self.repository_entry(index, entry, cx)),
        )
    }

    fn repository_entry(&self, index: usize, entry: &Entry, cx: &Context<Self>) -> Div {
        let (label, root) = match entry.source {
            Source::Project => ("Project", None),
            Source::Worktree => ("Thread worktree", None),
            Source::Added => ("Added folder", None),
            Source::Discovered => (
                if matches!(self.repositories.subject, Some((_, Workspace::Worktree(_)))) {
                    "Thread repository"
                } else {
                    "Discovered"
                },
                self.repositories.subject.as_ref().map(|(_, w)| w.path()),
            ),
        };
        let path = root
            .as_ref()
            .and_then(|root| entry.path.strip_prefix(root).ok())
            .unwrap_or(&entry.path);
        let mut item = column().p(px(14.)).rounded(px(10.)).bg(ui::RAISED).child(
            row()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_ellipsis_middle()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(path_label(path)),
                )
                .child(hint(label)),
        );
        let revision = Serial(self.repositories.revision);
        let mut controls = row();
        match &entry.status {
            Ok(status) => {
                item = item.child(hint(summary(status)));
                for (id, label, op) in [
                    ("repo-review", "Review & commit", Operation::Review),
                    ("repo-branch", "Branches…", Operation::Branch),
                    ("repo-pr", "Pull request…", Operation::PullRequest),
                    ("repo-actions", "Actions…", Operation::Actions),
                ] {
                    controls = controls.child(
                        button((id, index), label)
                            .small()
                            .when(self.repositories.switching, |b| {
                                b.off("Switching branches…")
                            })
                            .acts_on((entry.path.clone(), revision))
                            .on_click(cx.listener(move |s, target, w, cx| {
                                s.repository_operation(op, target, w, cx)
                            })),
                    );
                }
            }
            Err(reason) => {
                item = item.child(hint(visible(reason).into_owned()).text_color(ui::DANGER))
            }
        }
        if entry.source == Source::Added {
            controls = controls.child(
                button(("repo-remove", index), "Remove folder")
                    .small()
                    .quiet()
                    .tip("Stop tracking this folder without changing any files")
                    .when(self.repositories.switching, |b| {
                        b.off("Switching branches…")
                    })
                    .when(self.has_repository_approval(&entry.path), |b| {
                        b.off("Revoke agent access first")
                    })
                    .when(self.shared_repository(&entry.path).is_some(), |b| {
                        b.off("Stop sharing Git first")
                    })
                    .acts_on((entry.path.clone(), revision))
                    .on_click(cx.listener(|s, (path, rev): &(PathBuf, Serial), _, cx| {
                        if s.repositories_current(*rev, cx) {
                            s.track_repository(path.clone(), false, cx);
                        }
                    })),
            );
        }
        item = item.child(controls);
        if entry.source == Source::Added
            && !entry
                .path
                .starts_with(&self.spaces[self.active].project.root)
        {
            item = item.child(self.repository_access(index, entry, cx));
        }
        if let Some((path, input)) = &self.repositories.branch
            && path == &entry.path
        {
            let name = input.read(cx).value().trim().to_owned();
            let mut actions = row();
            let mut choices = row();
            for (i, branch) in self
                .repositories
                .branch_names
                .iter()
                .filter(|b| b.contains(&name) && b.len() <= 120 && visible(b) == b.as_str())
                .take(6)
                .enumerate()
            {
                choices = choices.child(
                    button(("repo-branch-option", i), branch.clone())
                        .small()
                        .quiet()
                        .selected(name == *branch)
                        .when(self.repositories.switching, |b| {
                            b.off("Switching branches…")
                        })
                        .acts_on((input.entity_id(), branch.clone()))
                        .on_click(cx.listener(|s, (id, name): &(EntityId, String), w, cx| {
                            if let Some((_, input)) = &s.repositories.branch
                                && input.entity_id() == *id
                            {
                                input.update(cx, |field, cx| field.set_value(name.clone(), w, cx));
                                input.focus_handle(cx).focus(w, cx);
                            }
                        })),
                );
            }
            for (id, label, create) in [
                ("repo-create-branch", "Create and switch", true),
                ("repo-switch-branch", "Switch to existing", false),
            ] {
                actions = actions.child(
                    button(id, label)
                        .small()
                        .when(name.is_empty(), |b| b.off("Enter a branch name"))
                        .when(self.repositories.switching, |b| {
                            b.off("Switching branches…")
                        })
                        .acts_on((input.entity_id(), name.clone()))
                        .on_click(cx.listener(move |s, target, _, cx| {
                            s.switch_repository_branch(create, target, cx)
                        })),
                );
            }
            item = item
                .child(hint("Creating a branch keeps your edits. Switching to an existing branch needs a clean checkout."))
                .child(Input::new(input).aria_label("Local branch name").disabled(self.repositories.switching))
                .child(choices)
                .child(actions.child(
                    button("repo-cancel-branch", "Cancel").small().quiet()
                        .when(self.repositories.switching, |b| b.off("Switching branches…"))
                        .acts_on(input.entity_id()).on_click(cx.listener(|s, _, _, cx| {
                            s.repositories.branch = None;
                            cx.notify();
                        })),
                ));
        }
        item
    }
}
