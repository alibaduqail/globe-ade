//! For someone who has no project yet: a name, a place and one button.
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
    path::{Path, PathBuf},
};

pub(super) struct Form {
    name: Entity<InputState>,
    parent: PathBuf,
    /// Whether to turn on Git. Nothing while Globe doesn't know if there is one.
    git: Option<bool>,
    making: bool,
    error: Option<String>,
    /// It was opened from the app and not from the welcome, so that is where Back
    /// goes.
    pub(super) within: bool,
}

impl Form {
    pub(super) fn put_in(&mut self, parent: &Path) {
        self.parent = parent.to_owned();
        self.error = None;
    }

    fn folder(&self, cx: &App) -> Result<PathBuf, String> {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return Err("Give your project a name first.".into());
        }
        if name.starts_with('.') || name.contains(['/', ':']) {
            return Err("A name can’t start with a dot or have / or : in it.".into());
        }
        Ok(self.parent.join(name))
    }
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
    pub(super) fn open_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("My website"));
        cx.subscribe_in(
            &name,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.start_project(window, cx),
                InputEvent::Change => {
                    // It may have been about the name as it was.
                    if let Some(form) = &mut this.new_project {
                        form.error = None;
                    }
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        name.focus_handle(cx).focus(window, cx);
        self.new_project = Some(Form {
            name,
            parent: self
                .preferences
                .as_deref()
                .map(projects_folder)
                .unwrap_or_default(),
            git: None,
            making: false,
            error: None,
            within: false,
        });
        cx.spawn(async move |this, cx| {
            let installed = cx.background_spawn(async { git::installed() }).await;
            let _ = this.update(cx, |shell, cx| {
                if let Some(form) = shell.new_project.as_mut().filter(|_| installed) {
                    form.git = Some(true);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn leave_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_project.as_ref().is_some_and(|form| form.making) {
            return;
        }
        match self.new_project.take() {
            Some(form) if form.within => self.finish_welcome(window, cx),
            _ => self.welcome_step(Step::Projects, window, cx),
        }
    }

    fn start_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_project.as_mut().filter(|form| !form.making) else {
            return;
        };
        cx.notify();
        let folder = match form.folder(cx) {
            Ok(folder) => folder,
            Err(why) => {
                form.error = Some(why);
                return;
            }
        };
        form.making = true;
        form.error = None;
        let git = form.git == Some(true);
        cx.spawn_in(window, async move |this, cx| {
            let made = cx
                .background_spawn(async move { make(&folder, git).map(|()| folder) })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                let Some(form) = &mut shell.new_project else {
                    return;
                };
                form.making = false;
                match made {
                    Ok(folder) => {
                        shell.new_project = None;
                        shell.open_folders(vec![folder], window, cx);
                    }
                    Err(why) => form.error = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn new_project_view(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        let label = |text| div().font_weight(FontWeight::MEDIUM).child(text);
        let place = div()
            .flex()
            .items_center()
            .gap(px(10.))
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
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.choose_folder(w, cx))),
            );
        let git = form.git.map(|on| {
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
                            "Each agent then works on a copy, and you decide what goes into your project. Without it, agents change your files directly.",
                        )),
                )
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = &mut this.new_project {
                        form.git = form.git.map(|on| !on);
                        cx.notify();
                    }
                }))
        });
        div()
            .debug_selector(|| "new-project".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(label("Name"))
            .child(
                div().debug_selector(|| "new-project-name".into()).child(
                    Input::new(&form.name)
                        .disabled(form.making)
                        .aria_label("Name of the project"),
                ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(ui::MUTED)
                    .child("Globe makes a folder with this name. Your files go in it."),
            )
            .child(div().mt(px(8.)).child(label("Where")))
            .child(place)
            .children(git.map(|git| div().mt(px(8.)).child(git)))
            .children(form.error.clone().map(|why| {
                div()
                    .debug_selector(|| "new-project-error".into())
                    .text_size(px(13.))
                    .text_color(ui::DANGER)
                    .child(why)
            }))
    }

    pub(super) fn new_project_button(&self, form: &Form, cx: &mut Context<Self>) -> ui::Button {
        button(
            "new-project-make",
            if form.making {
                "Making it…"
            } else {
                "Make project"
            },
        )
        .main()
        .when(form.making, |button| button.off("One moment"))
        .acts_on(Fixed)
        .on_click(cx.listener(|this, _, w, cx| this.start_project(w, cx)))
    }
}
