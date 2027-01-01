//! Carry the selected conversation to another computer as a file or over SSH,
//! or bring one in, into this project or into a new one cloned from an address
//! the user types. The local host checks and prepares every move. A review
//! lives only while the panel, project, conversation and host it was made for
//! stay the same.
use super::{Page, Panel, Shell};
use crate::{
    cli::{
        moves::desktop::{self, Adopted, Arrived, Finished, Preview, Receipt, Source},
        ssh::target::Destination,
    },
    spaces::{InheritedWorkspace, Profile, Project, Settings},
};
use globe_core::{
    git::CloneSource,
    policy::{self, Capability},
};
use globe_engine::engine::space_id;
use gpui::{prelude::*, *};
use gpui_component::input::InputState;
use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

#[cfg(test)]
mod tests;
mod view;

const CHANGED: &str = "The conversation, project or local host changed. Nothing was written.";
const PICKER: &str = "Couldn’t open the file picker.";
const KNOWN: &str = "That folder is already a project in Globe. Open it and import there.";

#[derive(Default)]
pub(super) struct Moves {
    serial: usize,
    /// What was in front when the panel was asked for, before Settings took the focus.
    opening: Option<Target>,
    target: Option<Target>,
    step: Step,
    /// Made when the panel first opens, because a field needs the window.
    fields: Option<Fields>,
    received: Received,
    /// A stand-in for the system's OpenSSH.
    #[cfg(test)]
    ssh: Option<PathBuf>,
}

struct Fields {
    host: Entity<InputState>,
    port: Entity<InputState>,
    address: Entity<InputState>,
}

/// The private inbox, read when the panel opens and never while drawing.
#[derive(Default)]
enum Received {
    #[default]
    Unread,
    Reading {
        _task: Task<()>,
    },
    Listed(Vec<Arrived>),
    Failed(String),
}

#[derive(Clone, PartialEq)]
struct Target {
    space: EntityId,
    project: String,
    name: String,
    root: PathBuf,
    chat: Option<Conversation>,
}

#[derive(Clone, PartialEq)]
struct Conversation {
    thread: String,
    title: String,
    pane: EntityId,
    selected: EntityId,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Way {
    Export,
    Send,
    Import,
    /// Clone a repository into a new folder and add it as a project.
    Adopt,
}

#[derive(Default)]
enum Step {
    #[default]
    Ready,
    /// Choosing a file, or waiting for the host to prepare the review.
    Busy {
        _task: Task<()>,
    },
    Review(Box<Review>),
    /// Confirmed. What runs now goes on when the panel closes.
    Finishing {
        way: Way,
        _task: Task<()>,
    },
    Done(Way, Receipt),
    /// A clone that is now a project. Its import has a review of its own.
    Added(Box<Adopted>),
    Failed(String),
}

pub(super) struct Job {
    way: Way,
    serial: usize,
    target: Target,
    host: (PathBuf, String),
}

struct Review {
    job: Job,
    preview: Preview,
    blocks: Vec<SharedString>,
    read: Rc<Cell<bool>>,
    shown: std::time::Instant,
}

fn blocks(text: &str) -> Vec<SharedString> {
    text.split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .map(|block| SharedString::from(block.to_owned()))
        .collect()
}

fn file_name(title: &str) -> String {
    if !globe_core::portable::shareable_text(title) {
        return "conversation.globe-move".to_owned();
    }
    let mut name = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            name.extend(c.to_lowercase());
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
        if name.len() >= 80 || name.chars().count() >= 48 {
            break;
        }
    }
    let name = name.trim_end_matches('-');
    let name = if name.is_empty() {
        "conversation"
    } else {
        name
    };
    format!("{name}.globe-move")
}

impl Fields {
    fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let field = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Shell>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        Self {
            host: field("dev@work", window, cx),
            port: field("Optional", window, cx),
            address: field("https://example.com/team/project.git", window, cx),
        }
    }
}

impl Moves {
    fn ssh(&self) -> PathBuf {
        #[cfg(not(test))]
        return PathBuf::from(crate::cli::moves::SSH);
        #[cfg(test)]
        self.ssh.clone().expect("use a stub SSH program in tests")
    }
}

impl Shell {
    pub(super) fn open_moves(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.moves.opening = self.move_target_now(window, cx);
        if self.panel == Some(Panel::Move) && self.profile.is_none() {
            self.load_moves(window, cx);
        } else {
            self.open_panel(Panel::Move, window, cx);
        }
    }

    pub(super) fn load_moves(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_moves();
        self.moves.target = self
            .moves
            .opening
            .take()
            .or_else(|| self.move_target_now(window, cx));
        if self.moves.fields.is_none() {
            self.moves.fields = Some(Fields::new(window, cx));
        }
        self.read_received(cx);
        cx.notify();
    }

    /// Drops a picker, a pending check or a review. What the host is already
    /// writing, sending or cloning goes on, and its result waits for the panel.
    pub(super) fn close_moves(&mut self) {
        self.moves.target = None;
        if !matches!(
            self.moves.step,
            Step::Finishing { .. } | Step::Done(..) | Step::Added(_)
        ) {
            self.moves.step = Step::Ready;
            self.moves.serial = self.moves.serial.wrapping_add(1);
        }
    }

    /// The Globe profile. The inbox and the CLI's `globe move inbox` share it.
    fn move_home(&self) -> Option<PathBuf> {
        Some(self.preferences.as_deref()?.parent()?.to_owned())
    }

    fn read_received(&mut self, cx: &mut Context<Self>) {
        let home = self
            .move_home()
            .filter(|_| policy::current().allows(Capability::LinkedEnvironments));
        let Some(home) = home else {
            self.moves.received = Received::Unread;
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { desktop::received(&home) })
                .await;
            let _ = this.update(cx, |shell, cx| {
                if matches!(shell.moves.received, Received::Reading { .. }) {
                    shell.moves.received = match result {
                        Ok(arrived) => Received::Listed(arrived),
                        Err(error) => Received::Failed(error),
                    };
                    cx.notify();
                }
            });
        });
        self.moves.received = Received::Reading { _task: task };
    }

    fn move_target_now(&self, window: &Window, cx: &App) -> Option<Target> {
        if self.placeholder || self.welcome.is_some() || self.server_view().is_some() {
            return None;
        }
        let space = self.spaces.get(self.active)?;
        let chat = if space.page == Page::Chat {
            let selected = space.threads.get(space.selected)?.entity_id();
            let pane = self.focused_chat(window, cx);
            let chat = pane.read(cx);
            Some(Conversation {
                thread: chat.id().to_owned(),
                title: chat.summary().title.into_owned(),
                pane: pane.entity_id(),
                selected,
            })
        } else {
            None
        };
        Some(Target {
            space: space.id(),
            project: space_id(&space.project.root),
            name: space.project.name(),
            root: space.project.root.clone(),
            chat,
        })
    }

    fn current_move_target(&self, cx: &App) -> Option<&Target> {
        let target = self.moves.target.as_ref()?;
        let space = self.spaces.get(self.active)?;
        if self.panel != Some(Panel::Move)
            || self.profile.is_some()
            || self.server_view().is_some()
            || space.id() != target.space
            || space_id(&space.project.root) != target.project
        {
            return None;
        }
        if let Some(chat) = &target.chat
            && (space.page != Page::Chat
                || space.threads.get(space.selected)?.entity_id() != chat.selected
                || !space
                    .threads
                    .iter()
                    .any(|c| c.entity_id() == chat.pane && c.read(cx).id() == chat.thread))
        {
            return None;
        }
        Some(target)
    }

    /// Names what one move works on, as long as nothing has changed.
    pub(super) fn move_job(&mut self, way: Way, cx: &App) -> Option<Job> {
        if !policy::current().allows(Capability::LinkedEnvironments)
            || !matches!(self.moves.step, Step::Ready | Step::Failed(_))
        {
            return None;
        }
        let host = self.host.share_address()?;
        let target = self.current_move_target(cx)?.clone();
        if matches!(way, Way::Export | Way::Send) && target.chat.is_none() {
            return None;
        }
        self.moves.serial = self.moves.serial.wrapping_add(1);
        Some(Job {
            way,
            serial: self.moves.serial,
            target,
            host,
        })
    }

    /// Whether `job` still names what is in front. A changed target ends it.
    fn move_current(&mut self, job: &Job, cx: &mut Context<Self>) -> bool {
        if self.moves.serial != job.serial {
            return false;
        }
        if self.host.share_address().as_ref() == Some(&job.host)
            && self.current_move_target(cx) == Some(&job.target)
        {
            return true;
        }
        self.moves.step = Step::Failed(CHANGED.into());
        self.moves.serial = self.moves.serial.wrapping_add(1);
        cx.notify();
        false
    }

    /// Shows why a request was refused before anything started.
    fn refuse_move(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        if matches!(self.moves.step, Step::Ready | Step::Failed(_)) {
            self.moves.step = Step::Failed(error.into());
            self.moves.serial = self.moves.serial.wrapping_add(1);
            cx.notify();
        }
    }

    /// Ends a pick that gave no path.
    fn unpicked(&mut self, serial: usize, failed: bool, cx: &mut Context<Self>) {
        if self.moves.serial == serial {
            self.moves.step = if failed {
                Step::Failed(PICKER.into())
            } else {
                Step::Ready
            };
            cx.notify();
        }
    }

    /// Asks the host for the review of `job` on a background thread.
    fn prepare_move(
        &mut self,
        job: Job,
        prepare: impl FnOnce() -> Result<Preview, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { prepare() }).await;
            let _ = this.update(cx, |shell, cx| shell.prepared(job, result, cx));
        });
        self.moves.step = Step::Busy { _task: task };
        cx.notify();
    }

    fn choose_move_file(&mut self, way: Way, cx: &mut Context<Self>) {
        let Some(job) = self.move_job(way, cx) else {
            return;
        };
        let picked: Task<Result<Option<PathBuf>, ()>> = if way == Way::Export {
            let folder = dirs::document_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_default();
            let title = job
                .target
                .chat
                .as_ref()
                .map_or("", |chat| chat.title.as_str());
            let name = file_name(title);
            let answer = cx.prompt_for_new_path(&folder, Some(name.as_str()));
            cx.spawn(async move |_, _| answer.await.ok().and_then(Result::ok).ok_or(()))
        } else {
            let answer = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Review move file".into()),
            });
            cx.spawn(async move |_, _| {
                let paths = answer.await.ok().and_then(Result::ok).ok_or(())?;
                Ok(paths.and_then(|paths| paths.into_iter().next()))
            })
        };
        let serial = job.serial;
        let task = cx.spawn(async move |this, cx| {
            let file = picked.await;
            let _ = this.update(cx, |shell, cx| {
                let file = match file {
                    Ok(Some(file)) => file,
                    other => return shell.unpicked(serial, other.is_err(), cx),
                };
                if !shell.move_current(&job, cx) {
                    return;
                }
                let host = job.host.clone();
                let thread = job.target.chat.as_ref().map(|chat| chat.thread.clone());
                match (way, thread) {
                    (Way::Export, Some(thread)) => {
                        shell.prepare_move(
                            job,
                            move || desktop::prepare_export(host, thread, file),
                            cx,
                        );
                    }
                    (Way::Import, _) => {
                        let project = job.target.project.clone();
                        shell.prepare_move(
                            job,
                            move || desktop::prepare_import(host, project, Source::File(file)),
                            cx,
                        );
                    }
                    _ => shell.prepared(job, Err(CHANGED.into()), cx),
                }
            });
        });
        self.moves.step = Step::Busy { _task: task };
        cx.notify();
    }

    /// Reviews sending the conversation in front to the host in the fields.
    fn review_send(&mut self, cx: &mut Context<Self>) {
        let Some(fields) = &self.moves.fields else {
            return;
        };
        let destination =
            Destination::parse(&fields.host.read(cx).value(), &fields.port.read(cx).value());
        let destination = match destination {
            Ok(destination) => destination,
            Err(error) => return self.refuse_move(error, cx),
        };
        let Some(job) = self.move_job(Way::Send, cx) else {
            return;
        };
        let Some(chat) = &job.target.chat else {
            return;
        };
        let (host, thread, program) = (job.host.clone(), chat.thread.clone(), self.moves.ssh());
        self.prepare_move(
            job,
            move || desktop::prepare_send(host, thread, destination, program),
            cx,
        );
    }

    /// Reviews one received package into the project in front.
    fn review_received(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(home) = self.move_home() else {
            return;
        };
        let Some(job) = self.move_job(Way::Import, cx) else {
            return;
        };
        let (host, project) = (job.host.clone(), job.target.project.clone());
        self.prepare_move(
            job,
            move || desktop::prepare_import(host, project, Source::Inbox { home, id }),
            cx,
        );
    }

    /// Reviews a clone into a new folder for a package that has no project
    /// here. `received` names an inbox package. Otherwise a file picker opens.
    fn choose_adoption(&mut self, received: Option<String>, cx: &mut Context<Self>) {
        let (Some(fields), Some(preferences)) = (&self.moves.fields, self.preferences.clone())
        else {
            return;
        };
        let address = fields.address.read(cx).value().trim().to_owned();
        if let Err(error) = desktop::check_address(&address) {
            return self.refuse_move(error, cx);
        }
        let Some(home) = self.move_home() else {
            return;
        };
        let Some(job) = self.move_job(Way::Adopt, cx) else {
            return;
        };
        let name = CloneSource::parse(&address)
            .map(|source| source.suggested_name().to_owned())
            .unwrap_or_default();
        let parent = super::startup::projects_folder(&preferences);
        let file: Option<Task<Result<Option<PathBuf>, ()>>> = received.is_none().then(|| {
            let answer = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Review move file".into()),
            });
            cx.spawn(async move |_, _| {
                let paths = answer.await.ok().and_then(Result::ok).ok_or(())?;
                Ok(paths.and_then(|paths| paths.into_iter().next()))
            })
        });
        let serial = job.serial;
        let task = cx.spawn(async move |this, cx| {
            let source = match (received, file) {
                (Some(id), _) => Source::Inbox {
                    home: home.clone(),
                    id,
                },
                (None, Some(file)) => match file.await {
                    Ok(Some(file)) => Source::File(file),
                    other => {
                        let _ = this.update(cx, |s, cx| s.unpicked(serial, other.is_err(), cx));
                        return;
                    }
                },
                (None, None) => return,
            };
            let folder = this.update(cx, |shell, cx| {
                (shell.moves.serial == serial).then(|| {
                    let answer = cx.prompt_for_new_path(&parent, Some(name.as_str()));
                    cx.spawn(async move |_, _| answer.await.ok().and_then(Result::ok).ok_or(()))
                })
            });
            let Ok(Some(folder)) = folder else {
                return;
            };
            let folder = folder.await;
            let _ = this.update(cx, |shell, cx| {
                let folder = match folder {
                    Ok(Some(folder)) => folder,
                    other => return shell.unpicked(serial, other.is_err(), cx),
                };
                if shell.move_current(&job, cx) {
                    shell.prepare_move(
                        job,
                        move || desktop::prepare_adoption(source, &address, &folder, &home),
                        cx,
                    );
                }
            });
        });
        self.moves.step = Step::Busy { _task: task };
        cx.notify();
    }

    pub(super) fn prepared(
        &mut self,
        job: Job,
        result: Result<Preview, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.move_current(&job, cx) {
            return;
        }
        self.moves.step = match result {
            Ok(preview) => {
                self.moves.serial = self.moves.serial.wrapping_add(1);
                let job = Job {
                    serial: self.moves.serial,
                    ..job
                };
                self.page_scroll.set_offset(Point::default());
                Step::Review(Box::new(Review {
                    job,
                    blocks: blocks(&preview.text),
                    preview,
                    read: Rc::default(),
                    shown: cx.background_executor().now(),
                }))
            }
            Err(error) => Step::Failed(error),
        };
        cx.notify();
    }

    fn confirm_move(&mut self, serial: usize, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let ready = matches!(&self.moves.step, Step::Review(review)
            if review.job.serial == serial
                && review.read.get()
                && now - review.shown >= Duration::from_millis(500));
        if !ready {
            return;
        }
        let Step::Review(review) = std::mem::take(&mut self.moves.step) else {
            return;
        };
        if !self.move_current(&review.job, cx) {
            return;
        }
        let Review { job, preview, .. } = *review;
        let way = job.way;
        let task = cx.spawn_in(window, async move |this, cx| {
            // The folder's own settings are read here, off the window's thread.
            let result = cx
                .background_spawn(async move {
                    preview.finish().map(|finished| match finished {
                        Finished::Receipt(receipt) => Ok(receipt),
                        Finished::Adopted(adopted) => {
                            let workspace = crate::environment::inherited_workspace(&adopted.root);
                            Err((adopted, workspace))
                        }
                    })
                })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.moves.serial != serial {
                    return;
                }
                shell.moves.step = match result {
                    Ok(Ok(receipt)) => Step::Done(way, receipt),
                    Ok(Err((adopted, workspace))) => {
                        return shell.add_adopted(adopted, workspace, window, cx);
                    }
                    Err(error) => Step::Failed(error),
                };
                if shell.panel == Some(Panel::Move) {
                    shell.page_scroll.set_offset(Point::default());
                }
                cx.notify();
            });
        });
        self.moves.step = Step::Finishing { way, _task: task };
        cx.notify();
    }

    /// Adds the new checkout to the projects through the host, like a folder
    /// that an agent asked to register. The confirmed review covered this.
    fn add_adopted(
        &mut self,
        adopted: Adopted,
        inherited_workspace: InheritedWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = adopted.root.clone();
        let project = Project {
            root: root.clone(),
            profile: Profile {
                inherited_workspace,
                ..self.initial_profile(cx)
            },
            theme: self.free_theme(),
            last_thread: None,
            groups: Default::default(),
            snoozed: Default::default(),
            used_ms: 0,
            instructions: None,
        };
        let known = root.clone();
        let guard = move |settings: &Settings| -> Result<(), String> {
            if settings
                .projects
                .iter()
                .chain(&settings.removed)
                .any(|project| project.root == known)
            {
                return Err(KNOWN.into());
            }
            if known.canonicalize().ok().as_ref() != Some(&known) {
                return Err("The new folder moved before Globe could add it.".into());
            }
            Ok(())
        };
        let (sent, answer) = async_channel::bounded(1);
        self.register_reviewed_project(project, None, window, cx, guard, move |result| {
            let _ = sent.try_send(result);
        });
        let serial = self.moves.serial;
        let task = cx.spawn(async move |this, cx| {
            let result = answer
                .recv()
                .await
                .unwrap_or_else(|_| Err("Project save cancelled.".into()));
            let _ = this.update(cx, |shell, cx| {
                if shell.moves.serial != serial {
                    return;
                }
                shell.moves.step = match result {
                    Ok(()) => Step::Added(Box::new(adopted)),
                    Err(why) => Step::Failed(format!(
                        "The repository is in {}, but Globe couldn’t add it as a project. {why} Open that folder as a project and import the move there.",
                        crate::ui::path(&root)
                    )),
                };
                if shell.panel == Some(Panel::Move) {
                    shell.page_scroll.set_offset(Point::default());
                }
                cx.notify();
            });
        });
        self.moves.step = Step::Finishing {
            way: Way::Adopt,
            _task: task,
        };
        cx.notify();
    }

    /// Brings the added project to the front and reviews the same package
    /// into it. The host must see the fingerprint that the first review showed.
    fn review_adopted(&mut self, serial: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.moves.serial != serial || !matches!(self.moves.step, Step::Added(_)) {
            return;
        }
        let Step::Added(adopted) = std::mem::take(&mut self.moves.step) else {
            return;
        };
        self.moves.serial = self.moves.serial.wrapping_add(1);
        let Some(index) = self
            .spaces
            .iter()
            .position(|space| space.project.root == adopted.root)
        else {
            return self.refuse_move(
                "The new project is no longer in Globe. Open its folder as a project and import the move there.",
                cx,
            );
        };
        self.switch(index, window, cx);
        self.moves.target = self.move_target_now(window, cx);
        let Some(job) = self.move_job(Way::Import, cx) else {
            return self.refuse_move(CHANGED, cx);
        };
        let (host, project) = (job.host.clone(), job.target.project.clone());
        self.prepare_move(
            job,
            move || desktop::prepare_adopted(host, project, *adopted),
            cx,
        );
    }

    fn cancel_move(&mut self, serial: usize, cx: &mut Context<Self>) {
        let open = match &self.moves.step {
            Step::Review(review) => review.job.serial == serial,
            Step::Done(..) | Step::Added(_) | Step::Failed(_) => self.moves.serial == serial,
            _ => false,
        };
        if open {
            self.page_scroll.set_offset(Point::default());
            self.moves.step = Step::Ready;
            self.moves.serial = self.moves.serial.wrapping_add(1);
            cx.notify();
        }
    }

    fn open_moved(&mut self, serial: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Step::Done(Way::Import, receipt) = &self.moves.step else {
            return;
        };
        let Some(thread) = receipt
            .thread_id
            .clone()
            .filter(|_| self.moves.serial == serial)
        else {
            return;
        };
        self.moves.step = Step::Ready;
        self.moves.serial = self.moves.serial.wrapping_add(1);
        self.open_told(thread, window, cx);
    }
}
