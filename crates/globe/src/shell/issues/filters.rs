use super::*;
use globe_core::git::issues::Target;

pub(super) struct Controls {
    query: Entity<InputState>,
    labels: Entity<InputState>,
    assignee: Entity<InputState>,
    state: Option<State>,
    involvement: Involvement,
    sort: Sort,
    name: Entity<InputState>,
    managing: bool,
    removing: Option<String>,
}

impl Controls {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let query = field("Search, or open an item by its number, such as #123");
        let labels = field("Labels, separated by commas");
        let assignee = field("Assignee");
        let name = field("View name");
        for field in [&query, &labels, &assignee, &name] {
            cx.subscribe_in(field, window, |s, input, event: &InputEvent, _, cx| {
                let Some(controls) = &s.issues.controls else {
                    return;
                };
                if !s.issue_current(cx)
                    || s.issues.editor.is_some()
                    || s.issues.detail.is_some()
                    || s.issues.busy()
                {
                    return;
                }
                if matches!(event, InputEvent::PressEnter { .. }) {
                    if input == &controls.name && controls.managing {
                        s.save_issue_view(None, cx);
                    } else if [&controls.query, &controls.labels, &controls.assignee]
                        .contains(&input)
                    {
                        s.search_issues(cx);
                    }
                } else if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        Self {
            query,
            labels,
            assignee,
            name,
            state: Some(State::Open),
            involvement: Involvement::All,
            sort: Sort::Updated,
            managing: false,
            removing: None,
        }
    }

    fn filter(&self, cx: &App) -> Filter {
        Filter {
            state: self.state,
            sort: self.sort,
            involvement: self.involvement,
            query: self.query.read(cx).value().trim().to_owned(),
            labels: self
                .labels
                .read(cx)
                .value()
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect(),
            assignee: self
                .assignee
                .read(cx)
                .value()
                .trim()
                .trim_start_matches('@')
                .to_owned(),
        }
    }

    pub(super) fn clear_direct_lookup(&self, target: &Target, window: &mut Window, cx: &mut App) {
        let query = self.query.read(cx).value();
        if target.number(query.trim()).is_some() || query.trim().starts_with("https://") {
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn fill(&mut self, name: &str, f: &Filter, w: &mut Window, cx: &mut App) {
        self.state = f.state;
        self.involvement = f.involvement;
        self.sort = f.sort;
        self.removing = None;
        self.managing = false;
        for (input, value) in [
            (&self.name, name.to_owned()),
            (&self.query, f.query.clone()),
            (&self.labels, f.labels.join(", ")),
            (&self.assignee, f.assignee.clone()),
        ] {
            input.update(cx, |i, cx| i.set_value(value, w, cx));
        }
    }
}

impl Shell {
    pub(super) fn search_issues(&mut self, cx: &mut Context<Self>) {
        let (Some(controls), Some(client)) = (&self.issues.controls, &self.issues.client) else {
            return;
        };
        let f = controls.filter(cx);
        self.issues.notice = None;
        if let Some(number) = client.target().number(&f.query) {
            self.read_issue(number, 1, cx);
        } else if f.query.starts_with("https://") {
            match self.issue_link(&f.query) {
                Ok(item)
                    if client
                        .target()
                        .url(item.number)
                        .eq_ignore_ascii_case(&item.url) =>
                {
                    self.read_issue(item.number, 1, cx)
                }
                _ => {
                    self.issues.error = Some("Choose an issue URL from this repository.".into());
                    cx.notify();
                }
            }
        } else {
            self.list_issues(f, 1, cx);
        }
    }

    fn set_issue_filter(&mut self, set: impl FnOnce(&mut Controls), cx: &mut Context<Self>) {
        if self.issues.busy() {
            return;
        }
        if let Some(controls) = &mut self.issues.controls {
            set(controls);
            self.search_issues(cx);
        }
    }

    fn use_issue_view(&mut self, name: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let filter = match name {
            Some(name) => {
                let Some(view) = self.issues.views.as_ref().and_then(|v| v.items.get(name)) else {
                    return;
                };
                view.clone()
            }
            None => Filter::default(),
        };
        if let Some(controls) = &mut self.issues.controls {
            controls.fill(name.unwrap_or_default(), &filter, window, cx);
            self.search_issues(cx);
        }
    }

    fn save_issue_view(&mut self, remove: Option<String>, cx: &mut Context<Self>) {
        let (Some(controls), Some(views)) = (&mut self.issues.controls, self.issues.views.clone())
        else {
            return;
        };
        let (name, filter) = match remove {
            Some(name) if controls.removing.as_ref() == Some(&name) => (name, None),
            Some(name) => {
                controls.removing = Some(name);
                cx.notify();
                return;
            }
            None => (
                controls.name.read(cx).value().trim().to_owned(),
                Some(controls.filter(cx)),
            ),
        };
        let removed = filter.is_none();
        self.issue_job(
            Job::Save,
            move |_| views.change(&name, filter),
            move |s, views, _| {
                s.issues.views = Some(views);
                if let Some(c) = &mut s.issues.controls {
                    c.removing = None;
                }
                s.issues.notice = Some(
                    if removed {
                        "View removed."
                    } else {
                        "View saved on this device."
                    }
                    .into(),
                );
            },
            cx,
        );
    }

    pub(super) fn issue_filters(&self, client: &Client, cx: &Context<Self>) -> Div {
        let state = &self.issues;
        let Some(controls) = &state.controls else {
            return div();
        };
        let busy = state.busy();
        let revision = Serial(state.revision);
        let field = |input: &Entity<InputState>, name: &'static str| {
            div()
                .flex_1()
                .min_w(px(140.))
                .child(Input::new(input).w_full().aria_label(name).disabled(busy))
        };
        let choice = |id: &'static str, label: &'static str, active: bool| {
            button(id, label)
                .small()
                .quiet()
                .selected(active)
                .when(busy, |b| b.off("Waiting for the tracker…"))
                .acts_on((revision, id))
        };
        let mut fields = column()
            .child(
                row()
                    .child(
                        field(&controls.query, "Search issues")
                            .debug_selector(|| "issue-query".into()),
                    )
                    .child(
                        button("issue-search", "Search")
                            .small()
                            .when(busy, |b| b.off("Searching…"))
                            .acts_on(revision)
                            .on_click(cx.listener(|s, _, _, cx| s.search_issues(cx))),
                    )
                    .child(
                        button("issue-reset", "Reset")
                            .quiet()
                            .small()
                            .when(busy, |b| b.off("Waiting for the tracker…"))
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, w, cx| s.use_issue_view(None, w, cx))),
                    ),
            )
            .child(
                row()
                    .child(field(&controls.labels, "Filter by all labels"))
                    .child(field(&controls.assignee, "Filter by assignee")),
            )
            .child(
                row()
                    .children(
                        [
                            ("issue-open", "Open", Some(State::Open)),
                            ("issue-closed", "Closed", Some(State::Closed)),
                            ("issue-all", "All", None),
                        ]
                        .into_iter()
                        .map(|(id, label, state)| {
                            choice(id, label, controls.state == state).on_click(cx.listener(
                                move |s, _, _, cx| s.set_issue_filter(|c| c.state = state, cx),
                            ))
                        }),
                    )
                    .child(div().flex_1())
                    .children(
                        [
                            ("issue-updated", "Recently updated", Sort::Updated),
                            ("issue-created", "Newest", Sort::Created),
                        ]
                        .into_iter()
                        .map(|(id, label, sort)| {
                            choice(id, label, controls.sort == sort).on_click(cx.listener(
                                move |s, _, _, cx| s.set_issue_filter(|c| c.sort = sort, cx),
                            ))
                        }),
                    ),
            )
            .child(
                row()
                    .children(
                        [
                            ("issue-everyone", "Anyone", Involvement::All),
                            ("issue-mine", "Assigned to me", Involvement::Assigned),
                            ("issue-authored", "Created by me", Involvement::Authored),
                            ("issue-mentioned", "Mentions me", Involvement::Mentioned),
                        ]
                        .into_iter()
                        .filter(|(_, _, i)| {
                            *i != Involvement::Mentioned
                                || !matches!(client.target().host, Host::GitLab | Host::Service(_))
                        })
                        .map(|(id, label, involvement)| {
                            choice(id, label, controls.involvement == involvement).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    s.set_issue_filter(|c| c.involvement = involvement, cx)
                                }),
                            )
                        }),
                    )
                    .child(div().flex_1())
                    .child(choice("issue-views", "Views", controls.managing).on_click(
                        cx.listener(|s, _, w, cx| {
                            if let Some(c) = &mut s.issues.controls {
                                c.managing = !c.managing;
                                c.removing = None;
                                if c.managing {
                                    c.name.focus_handle(cx).focus(w, cx);
                                }
                                cx.notify();
                            }
                        }),
                    )),
            );
        if let Some(list) = &state.listing
            && list.filter != controls.filter(cx)
            && !busy
        {
            fields = fields.child(hint("Press Return or Search to apply these filters."));
        }
        if controls.managing {
            fields = fields.child(self.saved_issue_views(controls, cx));
        }
        fields
    }

    fn saved_issue_views(&self, controls: &Controls, cx: &Context<Self>) -> Div {
        let Some(views) = &self.issues.views else {
            return hint(self.issues.views_error.clone().unwrap_or_default())
                .text_color(ui::WARNING);
        };
        let busy = self.issues.busy();
        let revision = Serial(self.issues.revision);
        let name = controls.name.read(cx).value().trim().to_owned();
        let label = if views.items.contains_key(&name) {
            "Update view"
        } else {
            "Save view"
        };
        let mut group = column()
            .p(px(12.))
            .rounded(px(10.))
            .bg(ui::RAISED)
            .child(hint("Save these filters and sort order on this device."))
            .child(
                row()
                    .child(
                        div().flex_1().min_w(px(100.)).child(
                            Input::new(&controls.name)
                                .w_full()
                                .aria_label("View name")
                                .disabled(busy),
                        ),
                    )
                    .child(
                        button("issue-save-view", label)
                            .small()
                            .when(busy, |b| b.off("Saving…"))
                            .when(name.is_empty(), |b| b.off("Name this view first."))
                            .acts_on((revision, name))
                            .on_click(cx.listener(|s, _, _, cx| s.save_issue_view(None, cx))),
                    ),
            );
        for (index, name) in views.items.keys().enumerate() {
            let removing = controls.removing.as_ref() == Some(name);
            group = group.child(
                row()
                    .child(
                        button(format!("issue-view-{index}"), visible(name).into_owned())
                            .small()
                            .quiet()
                            .when(busy, |b| b.off("Saving…"))
                            .acts_on((revision, name.clone()))
                            .on_click(cx.listener(|s, (_, name): &(Serial, String), w, cx| {
                                s.use_issue_view(Some(name), w, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .when(removing, |r| {
                        r.child(
                            button("issue-keep-view", "Keep")
                                .small()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(c) = &mut s.issues.controls {
                                        c.removing = None;
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        button(
                            format!("issue-remove-view-{index}"),
                            if removing {
                                "Confirm removal"
                            } else {
                                "Remove"
                            },
                        )
                        .quiet()
                        .small()
                        .when(busy, |b| b.off("Saving…"))
                        .when(removing, |b| b.danger())
                        .acts_on((
                            (revision, name.clone()),
                            if removing { "confirm" } else { "remove" },
                        ))
                        .on_click(cx.listener(
                            |s, ((_, name), _): &((Serial, String), &'static str), _, cx| {
                                s.save_issue_view(Some(name.clone()), cx)
                            },
                        )),
                    ),
            );
        }
        group
    }
}
