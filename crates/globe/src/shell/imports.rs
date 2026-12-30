use super::{OpenedFolder, Scratch, Shell};
use crate::{
    discovery::{Candidate, Discovery},
    glyph, migration,
    press::{Fixed, Press},
    ui::{self, button},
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

const SCRATCH_ERROR: &str =
    "Couldn’t create a new GlobeProjects/Untitled folder. Open a folder or make a new project.";

/// What covers the window from the start of an import until its result is read.
pub(super) enum Import {
    MakingFolder,
    /// The step under way, in words.
    Running(&'static str),
    Finished(Outcome),
}

pub(super) struct Outcome {
    chats: usize,
    /// Chats that Globe had already.
    known: usize,
    projects: usize,
    /// The names of folders that are no longer there.
    missing: Vec<String>,
    /// The apps whose history couldn't be read in full.
    errors: Vec<&'static str>,
}

fn count(number: usize, one: &str) -> String {
    match number {
        1 => format!("1 {one}"),
        _ => format!("{number} {one}s"),
    }
}

impl Outcome {
    /// Folders without any history open without a word.
    fn worth_telling(&self) -> bool {
        self.chats + self.known > 0 || !self.missing.is_empty() || !self.errors.is_empty()
    }

    pub(super) fn title(&self) -> String {
        match (self.chats, self.projects) {
            (0, _) if self.known > 0 => "No new chats".into(),
            (0, 0) => "Nothing was imported".into(),
            (0, _) => "No chats imported".into(),
            (chats, projects) => format!(
                "Imported {} in {}",
                count(chats, "chat"),
                count(projects, "project")
            ),
        }
    }

    fn known(&self) -> Option<String> {
        (self.known > 0).then(|| match self.known {
            1 => "1 chat was in Globe already and stays as it is.".into(),
            known => format!("{known} chats were in Globe already and stay as they are."),
        })
    }

    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !self.missing.is_empty() {
            problems.push(format!(
                "Couldn’t find {}. If a folder moved, open it from its new place.",
                self.missing.join(", ")
            ));
        }
        problems.extend(self.errors.iter().map(|source| match *source {
            "Globe storage" => "Some chats couldn’t be saved. Check that your disk has free space, then import again.".into(),
            app => format!("Some {app} messages couldn’t be read, so they are missing here. {app} still has them."),
        }));
        problems
    }
}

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

    /// Whether this computer has nothing to choose from.
    pub(super) fn nothing(&self) -> bool {
        self.folders.is_empty() && self.errors.is_empty()
    }

    /// Returns whether they were open.
    pub(super) fn close_options(&mut self) -> bool {
        std::mem::take(&mut self.editing)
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
            ("Branches and worktrees", prefs.worktrees),
            ("Project names", prefs.names),
            ("Include existing projects", self.include_existing),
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
                                    .text_color(ui::ACCENT)
                                    .child(if checked && !disabled { "☑" } else { "☐" }),
                            )
                            .child(name)
                            .when(disabled, |s| s.text_color(ui::FAINT))
                            .when(!disabled, |s| {
                                s.cursor_pointer()
                                    .hover(|s| s.bg(ui::HOVER))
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
        let path = ui::path(&root).replace(['\n', '\r'], " ");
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
                            .text_color(ui::MUTED)
                            .child(sources.clone()),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_ellipsis_start()
                    .text_size(px(12.))
                    .text_color(ui::MUTED)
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
            .border_color(ui::BORDER)
            .cursor_pointer()
            .when(checked, |s| s.bg(ui::SELECTED))
            .when(!checked, |s| s.hover(|s| s.bg(ui::HOVER)))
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
                            .bg(ui::ACCENT)
                            .child(glyph::CHECK.draw(px(16.), ui::ON_ACCENT))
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
                .child(div().text_size(px(12.)).text_color(ui::MUTED).child("Chats and settings you already have in Globe stay as they are. Sign-ins and permissions stay with each app."));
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
                    .small()
                    .selected(i == self.filter)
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
            .border_color(ui::BORDER)
            .bg(ui::SUNKEN);
        let list = if count == 0 {
            list.debug_selector(|| "import-empty".into())
                .flex()
                .items_center()
                .justify_center()
                .text_color(ui::MUTED)
                .px(px(14.))
                // A bare string would not wrap here, and lose both ends.
                .child(div().debug_selector(|| "import-none".into()).min_w_0().text_center().child(if other.is_some() {
                    "No projects to show. Other folders has the ones Globe isn’t sure about."
                } else if !self.include_existing && !self.existing.is_empty() {
                    "No new projects. To import chats for projects you already added, turn on “Include existing projects” in Options."
                } else {
                    "No project folders found."
                }))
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
        let action = button("import-selected", format!("Import selected ({selected})"))
            .main()
            .px(px(15.))
            .when(selected == 0, |import| import.off("Select a project first"))
            .acts_on(self.selected())
            .on_click(cx.listener(|this, _, w, cx| this.import_selected(w, cx)));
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
                            .text_color(ui::MUTED)
                            .child(if reviewing {
                                "These may be one-off chats. Choose folders individually."
                            } else if self.options.history {
                                "Bring projects and their chats from other apps on this computer."
                            } else {
                                "Bring projects without their chats."
                            }),
                    )
                    .child(settings),
            )
            .when(!self.errors.is_empty(), |s| {
                s.child(
                    div()
                        .debug_selector(|| "import-errors".into())
                        .text_size(px(13.))
                        .text_color(ui::DANGER)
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
                    .text_color(ui::MUTED)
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
        let within = self.welcome.replace(step).is_none();
        window.focus(&self.focus, cx);
        match step {
            Step::Accounts => self.subscriptions.update(cx, |view, cx| {
                view.in_settings = false;
                view.refresh(cx);
            }),
            Step::Projects if self.picker.is_none() => self.refresh_projects(cx),
            Step::Projects => {}
            Step::New => {
                self.open_new_project(window, cx);
                if let Some(form) = &mut self.new_project {
                    form.within = within;
                }
            }
        }
        cx.notify();
    }

    /// Goes on without a project of the user's own. The first chat then works in
    /// a folder that Globe makes now, and says so.
    pub(super) fn skip_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.placeholder {
            return self.finish_welcome(window, cx);
        }
        if self.importing.is_some() {
            return;
        }
        let folder = self.spaces[self.active].project.root.clone();
        self.importing = Some(Import::MakingFolder);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let made = cx
                .background_spawn(async move { super::startup::make_scratch(&folder) })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.importing = None;
                if !shell.placeholder {
                    return cx.notify();
                }
                if made.is_err() {
                    shell.error = Some(SCRATCH_ERROR);
                    return cx.notify();
                }
                if shell.spaces[shell.active].project.profile == crate::spaces::Profile::default() {
                    let profile = shell.initial_profile(cx);
                    shell.apply_default(shell.active, profile.model, cx);
                }
                shell.finish_welcome(window, cx);
                shell
                    .engine
                    .loaded(&shell.spaces[shell.active].project.root);
            });
        })
        .detach();
    }

    pub(super) fn finish_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.error == Some(SCRATCH_ERROR) {
            self.error = None;
        }
        self.welcome = None;
        self.new_project = None;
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
        if paths.is_empty() || self.importing.is_some() || self.deleting_project() {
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
        let scratch = cx.try_global::<Scratch>().cloned();
        self.importing = Some(Import::Running("Checking T3 Code…"));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (sender, stages) = async_channel::unbounded();
            let job = cx.background_spawn(async move {
                let result =
                    home.zip(storage)
                        .map_or_else(migration::Report::default, |(home, storage)| {
                            migration::run(&home, storage, &paths, options, |stage| {
                                let _ = sender.try_send(stage);
                            })
                        });
                // Only import the selected directory, never its replacement.
                let folders = paths
                    .iter()
                    .filter(|p| p.is_dir() && p.canonicalize().as_ref().ok() == Some(*p))
                    .map(|root| OpenedFolder {
                        workspace: OpenedFolder::workspace(root, scratch.as_ref()),
                        initial_workspace: None,
                        root: root.clone(),
                    })
                    .collect();
                (paths, folders, result)
            });
            while let Ok(stage) = stages.recv().await {
                let _ = this.update(cx, |shell, cx| {
                    shell.importing = Some(Import::Running(stage));
                    cx.notify();
                });
            }
            let (paths, folders, result) = job.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |shell, cx| {
                    shell.complete_import(paths, folders, result, window, cx)
                })
            });
        })
        .detach();
    }

    fn complete_import(
        &mut self,
        paths: Vec<PathBuf>,
        folders: Vec<OpenedFolder>,
        result: migration::Report,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.importing = None;
        let available = |path: &Path| folders.iter().any(|folder| folder.root == path);
        let missing = paths.iter().filter(|path| !available(path));
        let missing = missing
            .map(|path| path.file_name().unwrap_or(path.as_os_str()))
            .map(|name| name.to_string_lossy().into_owned());
        let outcome = Outcome {
            chats: result.imported,
            known: result.known,
            projects: folders.len(),
            missing: missing.collect(),
            errors: result.errors,
        };
        if !self.placeholder && result.imported > 0 {
            for (i, space) in self.spaces.iter().enumerate() {
                if available(&space.project.root) {
                    self.load_threads(i, window, cx);
                }
            }
        }
        self.add_projects(folders, result.profiles, window, cx);
        if self.welcome.is_none() {
            if self.error.is_some() {
                self.open_settings(window, cx);
                self.select_panel(super::Panel::Spaces, window, cx);
            } else {
                self.close_settings(window, cx);
            }
        }
        if outcome.worth_telling() {
            self.importing = Some(Import::Finished(outcome));
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn leave_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.importing, Some(Import::Finished(_))) {
            self.importing = None;
            self.focus_page(window, cx);
            cx.notify();
        }
    }

    pub(super) fn import_view(&self, import: &Import, root: Div, cx: &mut Context<Self>) -> Div {
        let title = match import {
            Import::MakingFolder => "Making a folder…".into(),
            Import::Running(_) => "Importing projects".into(),
            Import::Finished(outcome) => outcome.title(),
        };
        let line = |text: String| div().max_w(px(480.)).text_center().child(text);
        let theme = self.spaces[self.active].project.theme;
        let page = root
            .bg(ui::CARD)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(15.))
            .text_size(px(14.))
            .child(theme.backdrop(&self.grain, None))
            .child(
                svg()
                    .data(include_bytes!("../../../../assets/globe-mark.svg"))
                    .size(px(68.))
                    .text_color(rgb(0xd1ffed)),
            )
            .child(
                div()
                    .debug_selector(|| "import-title".into())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(24.))
                    .child(title),
            );
        match import {
            Import::MakingFolder => page,
            Import::Running(stage) => {
                page.child(line((*stage).into()).debug_selector(|| "import-progress".into()))
            }
            Import::Finished(outcome) => page
                .children(outcome.known().map(line))
                .children(outcome.problems().into_iter().map(|problem| {
                    line(problem)
                        .debug_selector(|| "import-problem".into())
                        .text_color(ui::WARNING)
                }))
                .child(
                    button("import-done", "Done")
                        .main()
                        .mt(px(8.))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.leave_import(w, cx))),
                )
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "escape") {
                        this.leave_import(w, cx);
                        cx.stop_propagation();
                    }
                })),
        }
    }
}
