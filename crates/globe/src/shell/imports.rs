use super::{Shell, settings::button};
use crate::{
    discovery::{Candidate, Discovery},
    migration,
    press::{Fixed, Press},
};
use gpui::{prelude::*, *};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

const FILTERS: [(&str, &str); 4] = [
    ("import-all", "Projects"),
    ("import-t3", "T3 Code"),
    ("import-claude", "Claude Code"),
    ("import-codex", "Codex"),
];

const OTHER_FOLDERS: usize = FILTERS.len();

pub(super) struct Picker {
    folders: Vec<Candidate>,
    project_count: usize,
    errors: Vec<&'static str>,
    existing: Vec<PathBuf>,
    include_existing: bool,
    options: migration::Options,
    editing: bool,
    indices_by_filter: [Vec<usize>; FILTERS.len() + 1],
    filter: usize,
    selected: BTreeSet<usize>,
}

impl Picker {
    pub(super) fn new(data: Discovery, existing: Vec<PathBuf>) -> Self {
        let project_count = data.projects.len();
        let mut folders = data.projects;
        folders.extend(data.other_folders);
        let mut picker = Self {
            folders,
            project_count,
            errors: data.errors,
            existing,
            include_existing: false,
            options: Default::default(),
            editing: false,
            indices_by_filter: Default::default(),
            filter: 0,
            selected: BTreeSet::new(),
        };
        picker.reindex();
        picker
    }

    fn reindex(&mut self) {
        self.indices_by_filter = Default::default();
        for (i, folder) in self.folders.iter().enumerate() {
            if !self.include_existing && self.existing.contains(&folder.root) {
                self.selected.remove(&i);
                continue;
            }
            if i >= self.project_count {
                self.indices_by_filter[OTHER_FOLDERS].push(i);
                continue;
            }
            self.indices_by_filter[0].push(i);
            for (filter, (_, source)) in FILTERS.iter().enumerate().skip(1) {
                if folder.sources.contains(source) {
                    self.indices_by_filter[filter].push(i);
                }
            }
        }
        if self.filter == OTHER_FOLDERS && self.indices_by_filter[OTHER_FOLDERS].is_empty() {
            self.filter = 0;
        }
    }

    fn choices(&self, cx: &mut Context<Shell>) -> Stateful<Div> {
        let prefs = self.options;
        let choices = [
            ("Chat history", prefs.history),
            ("Pinned and archived chats", prefs.organization),
            ("Models and providers", prefs.models),
            ("Branches and linked worktrees", prefs.worktrees),
            ("Project names", prefs.names),
            ("Include existing spaces", self.include_existing),
        ];
        div()
            .id("migration-options")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(
                choices
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| *i != 5 || !self.existing.is_empty())
                    .map(|(i, (name, checked))| {
                        let disabled = !prefs.history && matches!(i, 1 | 3);
                        div()
                            .id(("migration-option", i))
                            .debug_selector(move || format!("migration-option-{i}"))
                            .role(Role::CheckBox)
                            .aria_toggled((checked && !disabled).into())
                            .aria_label(name)
                            .flex()
                            .items_center()
                            .h(px(34.))
                            .gap(px(9.))
                            .rounded(px(7.))
                            .px(px(9.))
                            .child(
                                div()
                                    .w(px(18.))
                                    .text_color(rgb(0xc8bafa))
                                    .child(if checked && !disabled { "☑" } else { "☐" }),
                            )
                            .child(name)
                            .when(disabled, |s| s.opacity(0.45))
                            .when(!disabled, |s| {
                                s.cursor_pointer()
                                    .hover(|s| s.bg(rgba(0xffffff12)))
                                    .acts_on(Fixed)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(p) = &mut this.picker {
                                            match i {
                                                0 => p.options.history = !checked,
                                                1 => p.options.organization = !checked,
                                                2 => p.options.models = !checked,
                                                3 => p.options.worktrees = !checked,
                                                4 => p.options.names = !checked,
                                                _ => {
                                                    p.include_existing = !checked;
                                                    p.reindex();
                                                }
                                            }
                                            cx.notify();
                                        }
                                    }))
                            })
                    }),
            )
    }

    pub(super) fn selected(&self) -> Vec<PathBuf> {
        self.selected
            .iter()
            .map(|&i| self.folders[i].root.clone())
            .collect()
    }

    fn row(&self, row: usize, shell: Entity<Shell>) -> Stateful<Div> {
        let index = self.indices_by_filter[self.filter][row];
        let project = &self.folders[index];
        let checked = self.selected.contains(&index);
        let root: Arc<Path> = project.root.as_path().into();
        let path = root.to_string_lossy().replace(['\n', '\r'], " ");
        let name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy()
            .replace(['\n', '\r'], " ");
        let sources = project.sources.join(" · ");
        let info = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(0xc1b4f3))
                            .child(sources.clone()),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_ellipsis_start()
                    .text_size(px(12.))
                    .text_color(rgb(0xaaa9b5))
                    .child(path.clone()),
            );
        div()
            .id(root.clone())
            .debug_selector(move || format!("import-row-{row}"))
            .role(Role::CheckBox)
            .aria_label(format!("{path} · {sources}"))
            .aria_toggled(checked.into())
            .w_full()
            .h(px(58.))
            .flex()
            .items_center()
            .px(px(12.))
            .gap(px(11.))
            .border_b_1()
            .border_color(rgba(0xffffff12))
            .cursor_pointer()
            .when(checked, |s| s.bg(rgb(0x3b3550)))
            .when(!checked, |s| s.hover(|s| s.bg(rgba(0xffffff0e))))
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(17.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgba(0xffffff55))
                    .when(checked, |s| {
                        s.flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0xd5cafc))
                            .text_color(rgb(0x231b34))
                            .child("✓")
                    }),
            )
            .child(info)
            .acts_on(root.to_path_buf())
            .on_click(move |root, _, cx| {
                shell.update(cx, |this, cx| {
                    if let Some(picker) = &mut this.picker
                        && let Some(index) = picker.folders.iter().position(|p| p.root == *root)
                    {
                        if !picker.selected.insert(index) {
                            picker.selected.remove(&index);
                        }
                        cx.notify();
                    }
                });
            })
    }

    pub(super) fn view(&self, cx: &mut Context<Shell>) -> Div {
        let settings = button(
            "import-options",
            if self.editing { "Done" } else { "Options…" },
        )
        .debug_selector(|| "import-options".into())
        .acts_on(Fixed)
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(p) = &mut this.picker {
                p.editing = !p.editing;
                cx.notify();
            }
        }));
        if self.editing {
            return div().flex().flex_col().flex_1().min_h_0().gap(px(8.))
                .child(div().flex().justify_between().items_center().child("What to import").child(settings))
                .child(self.choices(cx))
                .child(div().text_size(px(12.)).text_color(rgb(0xb5b4bf)).child("Existing chats and space profiles are preserved. Credentials and permissions stay with each app."));
        }
        let reviewing = self.filter == OTHER_FOLDERS;
        let other = (!self.indices_by_filter[OTHER_FOLDERS].is_empty())
            .then_some(("import-other", "Other folders"));
        let filters = FILTERS
            .into_iter()
            .chain(other)
            .enumerate()
            .map(|(i, (id, label))| {
                button(id, label)
                    .px(px(7.))
                    .text_size(px(12.))
                    .debug_selector(move || id.into())
                    .role(Role::Button)
                    .aria_selected(i == self.filter)
                    .when(i == self.filter, |s| s.bg(rgb(0x443c5d)))
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(picker) = &mut this.picker {
                            picker.filter = i;
                            cx.notify();
                        }
                    }))
            });
        let visible = &self.indices_by_filter[self.filter];
        let count = visible.len();
        let all_selected = visible.iter().all(|i| self.selected.contains(i));
        let label = if all_selected {
            "Clear shown"
        } else {
            "Select all"
        };
        let toggle_all = button("import-toggle-all", label)
            .debug_selector(|| "import-toggle-all".into())
            .role(Role::Button)
            .acts_on(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(picker) = &mut this.picker
                    && picker.filter != OTHER_FOLDERS
                {
                    let visible = &picker.indices_by_filter[picker.filter];
                    if all_selected {
                        for i in visible {
                            picker.selected.remove(i);
                        }
                    } else {
                        picker.selected.extend(visible);
                    }
                    cx.notify();
                }
            }));
        let list = div()
            .debug_selector(|| "import-list".into())
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(rgba(0xffffff19))
            .bg(rgb(0x18181d));
        let list = if count == 0 {
            list.debug_selector(|| "import-empty".into())
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0xb5b4bf))
                .text_center()
                .px(px(14.))
                .child(if other.is_some() {
                    "No projects to show. Check Other folders for scratch workspaces and unrecognized projects."
                } else if !self.include_existing && !self.existing.is_empty() {
                    "No new folders. Include existing spaces in Options to import their chats."
                } else {
                    "No project folders found."
                })
        } else {
            let shell = cx.entity();
            let rows = uniform_list(("import-list", self.filter), count, move |range, _, cx| {
                let Some(picker) = &shell.read(cx).picker else {
                    return Vec::new();
                };
                range.map(|i| picker.row(i, shell.clone())).collect()
            });
            list.child(rows.size_full())
        };
        let selected = self.selected.len();
        let action = div()
            .id("import-selected")
            .debug_selector(|| "import-selected".into())
            .role(Role::Button)
            .h(px(30.))
            .px(px(16.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .bg(rgb(0xd5cafc))
            .text_color(rgb(0x231b34))
            .child(format!("Import selected ({selected})"))
            .when(selected == 0, |s| s.opacity(0.4))
            .when(selected > 0, |s| {
                s.cursor_pointer()
                    .hover(|s| s.bg(rgb(0xe4dcff)))
                    .acts_on(self.selected())
                    .on_click(cx.listener(|this, _, w, cx| this.import_selected(w, cx)))
            });
        div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(rgb(0xb5b4bf))
                            .child(if reviewing {
                                "These may be one-off chats. Choose folders individually."
                            } else if self.options.history {
                                "Import selected folders with their local chats."
                            } else {
                                "Import folders without chat history."
                            }),
                    )
                    .child(settings),
            )
            .when(!self.errors.is_empty(), |s| {
                s.child(
                    div()
                        .debug_selector(|| "import-errors".into())
                        .text_size(px(13.))
                        .text_color(rgb(0xffbba3))
                        .child(format!(
                            "Couldn’t read projects from {}.",
                            self.errors.join(", ")
                        )),
                )
            })
            .child(div().flex().gap(px(4.)).children(filters))
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(13.))
                    .text_color(rgb(0xb5b4bf))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .when(count > 0 && !reviewing, |s| s.child(toggle_all))
                            .child(format!("{count} shown")),
                    )
                    .child(action),
            )
    }
}

impl Shell {
    pub(super) fn welcome_step(
        &mut self,
        step: super::welcome::Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::welcome::Step;
        self.welcome = Some(step);
        window.focus(&self.focus, cx);
        match step {
            Step::Accounts => self.subscriptions.update(cx, |view, cx| view.refresh(cx)),
            Step::Projects if self.picker.is_none() => self.refresh_projects(cx),
            Step::Projects => {}
        }
        cx.notify();
    }

    pub(super) fn finish_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome = None;
        self.placeholder = false;
        self.picker = None;
        self.scan = None;
        self.activate(window, cx);
        self.save();
        cx.notify();
    }

    pub(super) fn import_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &self.picker else { return };
        let paths = picker.selected();
        let options = picker.options;
        if paths.is_empty() || self.importing.is_some() {
            return;
        }
        self.error = None;
        let storage = self
            .preferences
            .as_deref()
            .and_then(|p| p.parent())
            .map(PathBuf::from);
        let home = if cx.background_executor().is_test() {
            storage.clone()
        } else {
            dirs::home_dir()
        };
        let (Some(home), Some(storage)) = (home, storage) else {
            self.complete_import(paths, Default::default(), window, cx);
            return;
        };
        self.importing = Some("Checking T3 Code…");
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (sender, stages) = async_channel::unbounded();
            let job = cx.background_spawn(async move {
                let result = migration::run(&home, storage, &paths, options, |stage| {
                    let _ = sender.try_send(stage);
                });
                (paths, result)
            });
            while let Ok(stage) = stages.recv().await {
                let _ = this.update(cx, |shell, cx| {
                    shell.importing = Some(stage);
                    cx.notify();
                });
            }
            let (paths, result) = job.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |shell, cx| {
                    shell.complete_import(paths, result, window, cx)
                })
            });
        })
        .detach();
    }

    fn complete_import(
        &mut self,
        paths: Vec<PathBuf>,
        result: migration::Report,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.importing = None;
        let available: Vec<_> = paths
            .iter()
            .filter(|p| p.is_dir() && p.canonicalize().as_ref().ok() == Some(*p))
            .cloned()
            .collect();
        let missing = available.len() != paths.len();
        if !self.placeholder && result.imported > 0 {
            for (i, space) in self.spaces.iter().enumerate() {
                if available.contains(&space.project.root) {
                    self.load_threads(i, window, cx);
                }
            }
        }
        self.add_projects(available, result.profiles, window, cx);
        if self.error.is_none() {
            self.error = if missing {
                Some("Some folders are no longer available")
            } else if !result.errors.is_empty() {
                Some("Some chat history couldn’t be imported. Retry in Import projects.")
            } else {
                None
            };
        }
        if self.welcome.is_none() {
            if self.error.is_some() {
                self.open_settings(window, cx);
                self.select_panel(super::Panel::Spaces, window, cx);
            } else {
                self.close_settings(window, cx);
            }
        }
        cx.notify();
    }
}
