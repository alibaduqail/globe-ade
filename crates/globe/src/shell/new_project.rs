//! Create a new project or clone a repository into a new folder.
use super::{Shell, startup::projects_folder, welcome::Step};
use crate::{
    glyph,
    press::{Fixed, Press},
    ui::{self, button},
};
use globe_core::git;
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

enum Progress {
    Idle,
    Creating,
    Cloning(git::Stop),
}

pub(super) struct Form {
    origin: Option<Entity<InputState>>,
    name: Entity<InputState>,
    parent: PathBuf,
    /// Whether to turn on Git. Nothing while Globe doesn't know if there is one.
    git: Option<bool>,
    progress: Progress,
    error: Option<String>,
    /// It was opened from the app and not from the welcome, so that is where Back
    /// goes.
    pub(super) within: bool,
}

impl Drop for Form {
    fn drop(&mut self) {
        if let Progress::Cloning(stop) = &self.progress {
            stop.now();
        }
    }
}

impl Form {
    fn busy(&self) -> bool {
        !matches!(self.progress, Progress::Idle)
    }

    pub(super) fn back_label(&self) -> &'static str {
        match self.progress {
            Progress::Cloning(_) => "Cancel clone",
            _ => "←  Back",
        }
    }

    pub(super) fn put_in(&mut self, parent: &Path) {
        if self.busy() {
            return;
        }
        self.parent = parent.to_owned();
        self.error = None;
    }

    fn destination(&self, cx: &App) -> Result<(PathBuf, Option<git::CloneSource>), String> {
        let source = self
            .origin
            .as_ref()
            .map(|input| git::CloneSource::parse(&input.read(cx).value()))
            .transpose()?;
        let value = self.name.read(cx).value();
        let name = match (value.trim(), &source) {
            ("", Some(source)) => source.suggested_name(),
            (name, _) => name,
        };
        if name.is_empty() {
            return Err("Give your project a name first.".into());
        }
        if name.starts_with('.')
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
        {
            return Err(
                "Use a single folder name without a leading dot, slashes or a colon.".into(),
            );
        }
        if source.is_some() && !self.parent.is_absolute() {
            return Err("Choose a folder for the clone.".into());
        }
        Ok((self.parent.join(name), source))
    }
}

/// Git can leave a partial checkout behind on cancellation. Stage it privately
/// on the same disk. An existing file, folder or link always wins the last race.
fn clone_repository(
    folder: &Path,
    source: git::CloneSource,
    stop: &git::Stop,
) -> Result<git::Checked, String> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    const OWNER_ONLY: u32 = 0o700;
    const TAKEN: &str = "That name is already in use. Choose a different folder name or location.";
    let parent = folder.parent().ok_or("Choose a folder for the clone.")?;
    let name = folder.file_name().ok_or("Give the clone a folder name.")?;
    fs::create_dir_all(parent).map_err(|e| format!("Couldn’t create the parent folder. {e}"))?;
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("Couldn’t open that folder. {e}"))?;
    let destination = parent.join(name);
    if !matches!(destination.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(TAKEN.into());
    }
    let staging = tempfile::Builder::new()
        .prefix(".globe-clone-")
        .permissions(fs::Permissions::from_mode(OWNER_ONLY))
        .tempdir_in(&parent)
        .map_err(|e| format!("Couldn’t write to the chosen folder. {e}"))?;
    let checkout = source.clone_into(staging.path(), stop)?;
    if stop.stopped() {
        return Err("Clone cancelled.".into());
    }
    renameat_with(
        CWD,
        checkout.into_path(),
        CWD,
        &destination,
        RenameFlags::NOREPLACE,
    )
    .map_err(|e| {
        if e == rustix::io::Errno::EXIST {
            TAKEN.to_owned()
        } else {
            format!("Couldn’t put the checkout in the chosen folder. {e}")
        }
    })?;
    git::Workspace::Project(destination)
        .check()
        .map_err(String::from)
}

/// Makes a folder that wasn't there, or says why not and leaves nothing behind.
fn make(folder: &Path, git: bool) -> Result<(), String> {
    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Couldn’t make {}. {e}", ui::path(parent)))?;
    }
    fs::create_dir(folder).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!(
            "{} is there already. Choose another name, or go back and open that folder.",
            ui::path(folder)
        ),
        _ => format!("Couldn’t make {}. {e}", ui::path(folder)),
    })?;
    if git && let Err(why) = git::init(folder) {
        // Only what Git just wrote is in it. The folder goes only if it is empty.
        let _ = fs::remove_dir_all(folder.join(".git"));
        let _ = fs::remove_dir(folder);
        return Err(format!(
            "Git couldn’t start in the new folder. Turn off “Keep a history” to go on without it. {why}"
        ));
    }
    Ok(())
}

impl Shell {
    fn project_input(
        &mut self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        cx.subscribe_in(
            &input,
            window,
            |this, field, event: &InputEvent, window, cx| {
                let Some(form) = &mut this.new_project else {
                    return;
                };
                match event {
                    InputEvent::PressEnter { .. } => this.start_project(window, cx),
                    InputEvent::Change => {
                        form.error = None;
                        if form.origin.as_ref() == Some(field) {
                            let name = git::CloneSource::parse(&field.read(cx).value())
                                .map(|source| source.suggested_name().to_owned())
                                .unwrap_or_else(|_| "Repository name".into());
                            form.name
                                .update(cx, |input, cx| input.set_placeholder(name, window, cx));
                        }
                        cx.notify();
                    }
                    _ => {}
                }
            },
        )
        .detach();
        input.focus_handle(cx).focus(window, cx);
        input
    }

    pub(super) fn open_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.slide = None;
        self.welcome_step(Step::New, window, cx);
        self.project_source(true, window, cx);
    }

    fn project_source(&mut self, clone: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .new_project
            .as_ref()
            .is_none_or(|form| form.busy() || form.origin.is_some() == clone)
        {
            return;
        }
        let origin =
            clone.then(|| self.project_input("https://github.com/owner/repo.git", window, cx));
        if let Some(form) = &mut self.new_project {
            form.error = None;
            form.origin = origin;
            let placeholder = if clone {
                "Repository name"
            } else {
                "My website"
            };
            form.name.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
            if !clone {
                form.name.focus_handle(cx).focus(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn open_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.project_input("My website", window, cx);
        let id = name.entity_id();
        self.new_project = Some(Form {
            name,
            origin: None,
            parent: self
                .preferences
                .as_deref()
                .map(projects_folder)
                .unwrap_or_default(),
            git: None,
            progress: Progress::Idle,
            error: None,
            within: false,
        });
        cx.spawn(async move |this, cx| {
            let installed = cx.background_spawn(async { git::installed() }).await;
            let _ = this.update(cx, |shell, cx| {
                if let Some(form) = shell
                    .new_project
                    .as_mut()
                    .filter(|f| installed && f.name.entity_id() == id)
                {
                    form.git = Some(true);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn leave_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = self.new_project.as_ref().filter(|f| f.busy()) {
            if let Progress::Cloning(stop) = &form.progress {
                stop.now();
                cx.notify();
            }
            return;
        }
        match self.new_project.take() {
            Some(form) if form.within => self.finish_welcome(window, cx),
            _ => self.welcome_step(Step::Projects, window, cx),
        }
    }

    fn start_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_project.as_mut().filter(|form| !form.busy()) else {
            return;
        };
        cx.notify();
        let (folder, source) = match form.destination(cx) {
            Ok(folder) => folder,
            Err(why) => {
                form.error = Some(why);
                return;
            }
        };
        let stop = git::Stop::default();
        form.progress = if source.is_some() {
            Progress::Cloning(stop.clone())
        } else {
            Progress::Creating
        };
        form.error = None;
        let git = form.git == Some(true);
        let id = form.name.entity_id();
        cx.spawn_in(window, async move |this, cx| {
            let made = cx
                .background_spawn(async move {
                    match source {
                        Some(source) => {
                            clone_repository(&folder, source, &stop).map(git::Checked::into_path)
                        }
                        None => make(&folder, git).map(|()| folder),
                    }
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                let Some(form) = shell
                    .new_project
                    .as_mut()
                    .filter(|f| f.name.entity_id() == id)
                else {
                    return;
                };
                let stopped = matches!(&form.progress, Progress::Cloning(stop) if stop.stopped());
                form.progress = Progress::Idle;
                match made {
                    Ok(_) if stopped => {
                        form.error = Some(
                            "The clone finished before cancellation. Use Open folder to open it."
                                .into(),
                        )
                    }
                    Ok(folder) => {
                        form.progress = Progress::Creating;
                        shell.open_selected(vec![folder], window, cx, |_, _, _| {});
                    }
                    Err(_) if stopped => form.error = Some("Clone cancelled.".into()),
                    Err(why) => form.error = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn new_project_view(
        &self,
        form: &Form,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let label = |text| div().font_weight(FontWeight::MEDIUM).child(text);
        let place = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .when(compact, |row| row.child(label("Where")))
            .child(
                div()
                    .debug_selector(|| "new-project-place".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(ui::MUTED)
                    .child(ui::path(&form.parent)),
            )
            .child(
                button("new-project-change", "Change…")
                    .name("Change where the project goes")
                    .when(form.busy(), |b| b.off("One moment"))
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.choose_folder(w, cx))),
            );
        let clone = form.origin.is_some();
        let show_hint = !compact || form.error.is_none();
        let git = form.git.filter(|_| !clone).map(|on| {
            div()
                .id("new-project-git")
                .debug_selector(|| "new-project-git".into())
                .role(Role::CheckBox)
                .aria_toggled(on.into())
                .aria_label("Keep a history of changes with Git")
                .flex()
                .items_start()
                .gap(px(9.))
                .cursor_pointer()
                // Otherwise the name would lose the focus.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .child(
                    if on { glyph::BOX_CHOSEN } else { glyph::BOX }
                        .draw(px(18.), ui::ACCENT)
                        .mt(px(2.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child("Keep a history of changes with Git")
                        .child(div().text_size(px(13.)).text_color(ui::MUTED).child(
                            "Git lets agents work on separate branches. Without Git, they edit this folder directly.",
                        )),
                )
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = this.new_project.as_mut().filter(|f| !f.busy()) {
                        form.git = form.git.map(|on| !on);
                        cx.notify();
                    }
                }))
        });
        div()
            .debug_selector(|| "new-project".into())
            // PressEnter already submitted. A second platform edit for the
            // newline would clear the validation error on the same keystroke.
            .on_action(|_: &gpui_component::input::Enter, _, cx| cx.stop_propagation())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(if compact { 6. } else { 10. }))
            .child(
                div().flex().gap(px(6.))
                    .child(button("new-project-empty", "New folder")
                        .selected(!clone)
                        .when(form.busy(), |b| b.off("One moment"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.project_source(false, w, cx))))
                    .child(button("new-project-clone", "Clone repository")
                        .selected(clone)
                        .when(form.busy(), |b| b.off("One moment"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.project_source(true, w, cx))))
            )
            .when_some(form.origin.as_ref(), |view, origin| {
                view.child(label("Git address or local path"))
                    .child(div().debug_selector(|| "clone-origin".into()).child(
                        Input::new(origin).disabled(form.busy()).aria_label("Git address or local path"),
                    ))
                    .when(show_hint, |view| view.child(div().text_size(px(13.)).text_color(ui::MUTED)
                        .child("Use HTTPS, SSH or a full folder path. Keep passwords and tokens out of the address.")))
            })
            .child(label(if clone { "Folder name" } else { "Name" }))
            .child(
                div().debug_selector(|| "new-project-name".into()).child(
                    Input::new(&form.name)
                        .disabled(form.busy())
                        .aria_label("Name of the project"),
                ),
            )
            .when(!clone && show_hint, |view| view.child(
                div()
                    .text_size(px(13.))
                    .text_color(ui::MUTED)
                    .child("Globe makes a folder with this name. Your files go in it."),
            ))
            .when(!compact, |view| view.child(label("Where")))
            .child(place)
            .children(git.map(|git| div().mt(px(8.)).child(git)))
            .children(form.error.clone().map(|why| {
                div()
                    .id("new-project-error")
                    .debug_selector(|| "new-project-error".into())
                    .min_h(px(19.))
                    .max_h(px(if compact { 50. } else { 90. }))
                    .overflow_y_scroll()
                    .line_height(px(18.))
                    .text_size(px(13.))
                    .text_color(ui::DANGER)
                    .child(why)
            }))
    }

    pub(super) fn new_project_button(&self, form: &Form, cx: &mut Context<Self>) -> ui::Button {
        let title = match &form.progress {
            Progress::Cloning(stop) if stop.stopped() => "Cancelling…",
            Progress::Cloning(_) => "Cloning…",
            Progress::Creating => "Making it…",
            Progress::Idle if form.origin.is_some() => "Clone repository",
            Progress::Idle => "Make project",
        };
        button("new-project-make", title)
            .main()
            .when(form.busy(), |button| button.off("One moment"))
            .acts_on((
                (title, form.parent.clone()),
                (
                    form.name.read(cx).value(),
                    form.origin.as_ref().map(|o| o.read(cx).value()),
                ),
            ))
            .on_click(cx.listener(|this, _, w, cx| this.start_project(w, cx)))
    }
}
