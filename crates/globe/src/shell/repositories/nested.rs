use super::{
    view::{column, hint, path_label, row},
    *,
};
use crate::environment::project_config;
use globe_core::git::{CheckoutIdentity, NestedWorktree, Stop, Target, checkout_identity};
use globe_engine::engine::ThreadHandle;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Default)]
enum Step {
    #[default]
    Loading,
    Selecting,
    Review(Selection),
    Adding(Selection),
}

#[derive(Clone)]
enum Selection {
    Nested(Arc<[NestedWorktree]>),
    Independent(Arc<NestedWorktree>),
}

impl Selection {
    fn plans(&self) -> &[NestedWorktree] {
        match self {
            Self::Nested(plans) => plans,
            Self::Independent(plan) => std::slice::from_ref(plan.as_ref()),
        }
    }
}

#[derive(Default)]
pub(super) struct Choices {
    stop: Stop,
    step: Step,
    scope: Option<Scope>,
    tracked: Vec<PathBuf>,
    rows: BTreeMap<PathBuf, Result<NestedWorktree, String>>,
    independent: BTreeMap<PathBuf, Result<NestedWorktree, String>>,
    selected: BTreeMap<PathBuf, NestedWorktree>,
    error: Option<String>,
}

struct Scope {
    thread: ThreadHandle,
    turns: usize,
    parent: Target,
    identity: CheckoutIdentity,
}

impl Scope {
    fn check(&self) -> Result<(), String> {
        let current = self.thread.read_open(|thread| {
            thread.open()
                && !thread.has_unsettled_work()
                && thread.record().turn_count() == self.turns
                && thread.target().as_ref() == Some(&self.parent)
        });
        if current != Some(true)
            || !self.thread.engine().caught_up()
            || checkout_identity(&self.parent.root)?.as_ref() != Some(&self.identity)
        {
            return Err("The thread or worktree changed. Review the repositories again.".into());
        }
        Ok(())
    }

    fn create(&self, selection: &Selection, stop: &Stop) -> Result<(), String> {
        self.check()?;
        let plans = match selection {
            Selection::Independent(plan) => {
                return self
                    .thread
                    .add_independent_repository(&self.parent, plan, stop);
            }
            Selection::Nested(plans) => plans.as_ref(),
        };
        let project = &self.parent.project;
        let config = project_config::read(project)?;
        let (eligible, _) =
            discovery::candidates(project, &config.ignore_repositories, &mut Vec::new())?;
        // Check the entire selection before the first write. Each create also
        // rechecks its own plan under the parent and repository locks.
        for plan in plans {
            if stop.stopped() {
                return Err("Stopped.".into());
            }
            let path = &plan.target().project;
            if !eligible.contains(path) || &NestedWorktree::plan(&self.parent, path)? != plan {
                return Err(format!(
                    "{} changed or is no longer included. Review the repositories again.",
                    path_label(path)
                ));
            }
        }
        for plan in plans {
            self.check()?;
            let config = project_config::read(project)?;
            let relative = plan
                .target()
                .project
                .strip_prefix(project)
                .map_err(|_| "The project changed.")?;
            if config
                .ignore_repositories
                .iter()
                .any(|p| relative.starts_with(p))
            {
                return Err("This repository is now ignored in t3.json.".into());
            }
            plan.create(stop)?;
        }
        Ok(())
    }
}

impl Drop for Choices {
    fn drop(&mut self) {
        self.stop.now();
    }
}

fn available(
    parent: Target,
    thread: ThreadHandle,
    listed: &BTreeSet<PathBuf>,
    tracked: Vec<PathBuf>,
    stop: &Stop,
) -> Result<Choices, String> {
    let turns = thread.read(|t| t.record().turn_count());
    let identity = checkout_identity(&parent.root)?.ok_or("The thread worktree is missing.")?;
    let file = project_config::read(&parent.project)?;
    let (paths, limited) =
        discovery::candidates(&parent.project, &file.ignore_repositories, &mut Vec::new())?;
    let mut choices = Choices::default();
    if limited || paths.len() > MAX_REPOSITORIES {
        choices.error = Some("Only the first 128 nested repositories were checked.".into());
    }
    let cwd = Workspace::from(&parent).path();
    for path in paths.into_iter().take(MAX_REPOSITORIES) {
        if stop.stopped() {
            return Err("Stopped.".into());
        }
        let relative = path
            .strip_prefix(&parent.project)
            .map_err(|_| "This repository moved.")?;
        let destination = cwd.join(relative);
        if listed.contains(&destination) {
            continue;
        }
        let plan = NestedWorktree::plan(&parent, &path);
        choices.rows.insert(path, plan);
    }
    if turns == 0 && tracked.len() <= MAX_REPOSITORIES {
        for path in &tracked {
            if stop.stopped() {
                return Err("Stopped.".into());
            }
            if !path.is_absolute()
                || path.starts_with(&parent.project)
                || parent.project.starts_with(path)
                || tracked.iter().filter(|p| *p == path).count() != 1
                || parent
                    .tree
                    .companions
                    .iter()
                    .any(|repo| repo.project() == path)
            {
                continue;
            }
            let plan = NestedWorktree::plan_independent(&parent, path);
            if plan
                .as_ref()
                .is_ok_and(|p| listed.contains(&p.target().root))
            {
                continue;
            }
            choices.independent.insert(path.clone(), plan);
        }
    }
    choices.tracked = tracked;
    choices.scope = Some(Scope {
        thread,
        turns,
        parent,
        identity,
    });
    Ok(choices)
}

impl Shell {
    pub(super) fn other_repositories(&mut self, revision: Serial, cx: &mut Context<Self>) {
        if !self.repositories_current(revision, cx)
            || self.repositories.switching
            || self.repositories.nested.is_some()
        {
            return;
        }
        let (Some((_, Workspace::Worktree(parent))), Some(list)) = (
            self.repositories.subject.clone(),
            &self.repositories.listing,
        ) else {
            return;
        };
        let space = &self.spaces[self.active];
        let Some(thread) = self
            .engine
            .thread(space.threads[space.selected].read(cx).id())
        else {
            return;
        };
        let listed = list
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .chain(
                parent
                    .tree
                    .companions
                    .iter()
                    .map(|repo| list.root.join(repo.relative())),
            )
            .collect();
        let tracked = space.project.profile.tracked_repositories.clone();
        let choices = Choices::default();
        let stop = choices.stop.clone();
        self.repositories.nested = Some(choices);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { available(parent, thread, &listed, tracked, &stop) })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s.repositories_current(revision, cx) {
                    return;
                }
                let Some(choices) = &mut s.repositories.nested else {
                    return;
                };
                match result {
                    Ok(list) => *choices = list,
                    Err(why) => choices.error = Some(why),
                }
                choices.step = Step::Selecting;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn add_repositories(&mut self, paths: &[PathBuf], revision: Serial, cx: &mut Context<Self>) {
        if !self.repositories_current(revision, cx) {
            return;
        }
        let Some(choices) = &mut self.repositories.nested else {
            return;
        };
        let Step::Review(selection) = &choices.step else {
            return;
        };
        if paths.is_empty()
            || !selection
                .plans()
                .iter()
                .map(|p| &p.target().project)
                .eq(paths)
        {
            return;
        }
        let space = &self.spaces[self.active];
        if self.repositories.outdated
            || choices
                .scope
                .as_ref()
                .is_none_or(|scope| scope.parent.project != space.project.root)
            || choices.tracked != space.project.profile.tracked_repositories
        {
            choices.error = Some(
                "The folders changed. Return to Repositories and open Other repositories again."
                    .into(),
            );
            cx.notify();
            return;
        }
        let chat = space.threads[space.selected].read(cx);
        if let Some(reason) = chat
            .repository_ready(cx)
            .err()
            .or_else(|| chat.workspace_locked(cx))
        {
            choices.error = Some(reason.into());
            cx.notify();
            return;
        }
        let Some(scope) = choices.scope.take() else {
            return;
        };
        choices.error = None;
        let selection = selection.clone();
        choices.step = Step::Adding(selection.clone());
        let chat_id = space.threads[space.selected].entity_id();
        let stop = choices.stop.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { scope.create(&selection, &stop) })
                .await;
            let _ = this.update(cx, |s, cx| {
                // Registering a companion changes the worktree in the panel's subject.
                if s.panel != Some(Panel::Repositories)
                    || s.repositories.revision != revision.0
                    || s.repository_subject(cx).is_none_or(|(id, _)| id != chat_id)
                {
                    return;
                }
                s.page_scroll = ScrollHandle::new();
                s.open_repositories(cx);
                if let Err(why) = result {
                    s.repositories.error = Some(format!(
                        "Couldn’t finish adding repositories. {why} Any completed checkouts remain in this thread."
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn nested_view(
        &self,
        choices: &Choices,
        revision: Serial,
        cx: &Context<Self>,
    ) -> Div {
        let mut view = column()
            .child(
                row().child(
                    button("repo-other-back", "‹ Repositories")
                        .small()
                        .quiet()
                        .when(matches!(choices.step, Step::Adding(_)), |b| {
                            b.off("Wait for the checkout or stop it first")
                        })
                        .acts_on(revision)
                        .on_click(cx.listener(|s, rev, _, cx| {
                            if s.repositories_current(*rev, cx) {
                                s.open_repositories(cx);
                            }
                        })),
                ),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Other repositories"),
            );
        if let Some(why) = &choices.error {
            view = view.child(hint(visible(why).into_owned()).text_color(ui::DANGER));
        }
        if matches!(choices.step, Step::Loading) {
            return view.child(hint("Checking repositories…"));
        }
        if let Step::Review(selection) | Step::Adding(selection) = &choices.step {
            let plans = selection.plans();
            let independent = matches!(selection, Selection::Independent(_));
            view = view
                .child(hint(if independent {
                    "Git creates a new branch and a private checkout of committed files for this thread. Files and local edits in the shared folder stay unchanged. Agent access and Git sharing stay the same. Your draft stays unsent."
                } else {
                    "Git creates linked checkouts from committed files. Local edits stay in the original repositories. Branches and checkouts remain until you remove them in Git. Your draft stays unsent."
                }))
                .children(plans.iter().map(|plan| review(plan, independent)));
            if matches!(choices.step, Step::Adding(_)) {
                return view.child(
                    row().child("Adding repositories…").child(
                        button("repo-nested-stop", "Stop")
                            .small()
                            .danger()
                            .when(choices.stop.stopped(), |b| b.off("Stopping…"))
                            .acts_on(revision)
                            .on_click(cx.listener(|s, rev, _, cx| {
                                if s.repositories_current(*rev, cx)
                                    && let Some(state) = &s.repositories.nested
                                {
                                    state.stop.now();
                                    cx.notify();
                                }
                            })),
                    ),
                );
            }
            let paths: Vec<_> = plans.iter().map(|p| p.target().project.clone()).collect();
            return view.child(
                row()
                    .child(
                        button("repo-nested-cancel", "Edit selection")
                            .small()
                            .quiet()
                            .acts_on(revision)
                            .on_click(cx.listener(|s, rev, _, cx| {
                                if s.repositories_current(*rev, cx)
                                    && let Some(state) = &mut s.repositories.nested
                                    && matches!(state.step, Step::Review(_))
                                {
                                    state.step = Step::Selecting;
                                    s.page_scroll = ScrollHandle::new();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        button(
                            "repo-nested-confirm",
                            if paths.len() == 1 {
                                "Create checkout".to_owned()
                            } else {
                                format!("Create {} checkouts", paths.len())
                            },
                        )
                        .small()
                        .main()
                        .acts_on((paths, revision))
                        .on_click(cx.listener(
                            |s, (paths, rev): &(Vec<PathBuf>, Serial), _, cx| {
                                s.add_repositories(paths, *rev, cx)
                            },
                        )),
                    ),
            );
        }
        if !choices.independent.is_empty() {
            let rows = choices
                .independent
                .iter()
                .enumerate()
                .map(|(i, (path, plan))| {
                    let row = row().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .child(path_label(path)),
                    );
                    match plan {
                        Ok(_) => row.child(
                            button(("repo-independent", i), "Review checkout…")
                                .small()
                                .name(format!("Review private checkout of {}", path_label(path)))
                                .when(!choices.selected.is_empty(), |b| {
                                    b.off("Deselect nested repositories first")
                                })
                                .acts_on((path.clone(), revision))
                                .on_click(cx.listener(
                                    |s, (path, rev): &(PathBuf, Serial), _, cx| {
                                        if s.repositories_current(*rev, cx)
                                            && let Some(state) = &mut s.repositories.nested
                                            && matches!(state.step, Step::Selecting)
                                            && state.selected.is_empty()
                                            && let Some(Ok(plan)) = state.independent.get(path)
                                        {
                                            state.step = Step::Review(Selection::Independent(
                                                Arc::new(plan.clone()),
                                            ));
                                            s.page_scroll = ScrollHandle::new();
                                            cx.notify();
                                        }
                                    },
                                )),
                        ),
                        Err(reason) => row.child(hint(visible(reason).into_owned())),
                    }
                });
            view = view
                .child(hint(
                    "Tracked outside this project · Add one private checkout at a time.",
                ))
                .children(rows);
        }
        if choices.rows.is_empty() {
            return view.when(choices.independent.is_empty(), |v| {
                v.child(hint("No other repositories available."))
            });
        }
        let paths: Vec<_> = choices.selected.keys().cloned().collect();
        let review = row().child(
            button(
                "repo-nested-review",
                format!("Review selection ({})", paths.len()),
            )
            .small()
            .main()
            .when(paths.is_empty(), |b| b.off("Select a repository first"))
            .acts_on((paths, revision))
            .on_click(cx.listener(
                |s, (paths, rev): &(Vec<PathBuf>, Serial), _, cx| {
                    if s.repositories_current(*rev, cx)
                        && let Some(state) = &mut s.repositories.nested
                        && matches!(state.step, Step::Selecting)
                        && !paths.is_empty()
                        && state.selected.keys().eq(paths)
                    {
                        state.step = Step::Review(Selection::Nested(
                            state.selected.values().cloned().collect(),
                        ));
                        s.page_scroll = ScrollHandle::new();
                        cx.notify();
                    }
                },
            )),
        );
        let rows = choices.rows.iter().enumerate().map(|(i, (path, plan))| {
            let selected = choices.selected.contains_key(path);
            let label = if selected { "Deselect" } else { "Select" };
            let row = row()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(path_label(path)),
                )
                .when(choices.tracked.contains(path), |r| r.child(hint("Tracked")));
            match plan {
                Ok(_) => row.child(
                    button(("repo-nested", i), label)
                        .small()
                        .selected(selected)
                        .name(format!("{label} {}", path_label(path)))
                        .acts_on((path.clone(), (revision, label)))
                        .on_click(cx.listener(
                            move |s, (path, _): &(PathBuf, (Serial, &'static str)), _, cx| {
                                if s.repositories_current(revision, cx)
                                    && let Some(state) = &mut s.repositories.nested
                                    && matches!(state.step, Step::Selecting)
                                {
                                    if selected {
                                        state.selected.remove(path);
                                    } else if let Some(Ok(plan)) = state.rows.get(path) {
                                        state.selected.insert(path.clone(), plan.clone());
                                    }
                                    cx.notify();
                                }
                            },
                        )),
                ),
                Err(reason) => row.child(hint(visible(reason).into_owned())),
            }
        });
        view.child(hint("Choose one or more nested repositories inside the project. Ignored repositories are excluded."))
            .child(review)
            .children(rows)
    }
}

fn review(plan: &NestedWorktree, independent: bool) -> Div {
    let target = plan.target();
    let base = target.tree.base.as_deref().unwrap_or("HEAD");
    let start: String = target.tree.start.chars().take(10).collect();
    let (source, checkout) = if independent {
        (
            format!(
                "External source · {}",
                visible(&target.project.to_string_lossy())
            ),
            format!(
                "Private checkout · {}",
                visible(&target.root.to_string_lossy())
            ),
        )
    } else {
        (
            format!("Source · {}", path_label(&target.project)),
            format!("Checkout · {}", path_label(&target.root)),
        )
    };
    column()
        .p(px(10.))
        .rounded(px(8.))
        .bg(ui::RAISED)
        .child(hint(source).whitespace_normal())
        .child(hint(checkout).whitespace_normal())
        .child(hint(format!(
            "New branch · {} from {} ({start})",
            visible(&target.tree.branch),
            visible(base)
        )))
}
