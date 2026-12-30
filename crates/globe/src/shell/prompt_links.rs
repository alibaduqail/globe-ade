//! Review the destination before navigating or filling a composer.
//! Replacing a draft requires a separate confirmation.
use super::{Origin, Shell};
use crate::{
    chat::Chat,
    history::{Record, Visibility},
    models::Catalog,
    press::Serial,
};
use globe_engine::{engine::space_id, thread::Message};
use gpui::{
    AppContext, Context, Entity, EntityId, FocusHandle, Focusable, SharedString, Task, Window,
    actions,
};
use gpui_component::input::{InputEvent, InputState};
use link::{Hint, Link, Prompt};
use models::Selection;
use repository::Repository;
use std::{path::Path, rc::Rc};

mod copy;
mod link;
mod models;
mod repository;
#[cfg(test)]
mod tests;
mod view;

pub(crate) use copy::sent_message_menu;
pub(crate) use link::{LocalThread, recognizes};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use repository::github_pull;

actions!(
    globe,
    [OpenPromptLink, CopyPromptLink, CopyPromptLinkWithRepo]
);

#[derive(Default)]
pub(super) struct PromptLinks {
    revision: usize,
    dialog: Option<Dialog>,
    lookup: Option<Task<()>>,
    copy: Option<Task<()>>,
}

struct Dialog {
    previous: Option<FocusHandle>,
    focus: FocusHandle,
    current: Option<Entity<Chat>>,
    stage: Stage,
}

enum Stage {
    Paste(Entity<InputState>),
    Searching,
    Review(Rc<Review>, Option<usize>),
    Problem(&'static str),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Remote {
    pub server: EntityId,
    pub environment: String,
    pub thread: String,
    pub title: String,
    pub text: SharedString,
    pub attachments: usize,
}

enum Target {
    Scratch,
    Project(EntityId),
    Chat(Entity<Chat>, Message),
    Local(Entity<Chat>, LocalThread),
    Remote(Remote),
}

struct Choice {
    target: Target,
    label: String,
    selector: &'static str,
}

impl Choice {
    fn draft(&self) -> Option<(&str, usize)> {
        let (text, count) = match &self.target {
            Target::Chat(_, draft) => (draft.text.as_str(), draft.pictures.len()),
            Target::Remote(remote) => (remote.text.as_ref(), remote.attachments),
            _ => return None,
        };
        (!text.is_empty() || count != 0).then_some((text, count))
    }
}

struct Review {
    subject: String,
    notice: Option<&'static str>,
    prompt: Option<Prompt>,
    model: Option<(Hint, Selection)>,
    choices: Vec<Choice>,
}

fn checkout(root: &Path) -> Option<Repository> {
    Repository::read(&globe_core::git::local_origin(root)?.web_url()?)
}

impl Shell {
    pub(in crate::shell) fn reviewing_prompt_link(&self) -> bool {
        self.prompt_links.dialog.is_some()
    }

    fn begin_prompt_link(&mut self, stage: Stage, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt_links.dialog.is_some()
            || self.question.is_some()
            || self.importing.is_some()
            || self.editor.is_some()
            || self.overlaid()
        {
            return;
        }
        let current =
            if self.server_view().is_none() && self.panel.is_none() && self.welcome.is_none() {
                self.chat_in_front(window, cx)
            } else {
                None
            };
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        window.focus(&focus, cx);
        self.prompt_links.revision += 1;
        self.prompt_links.dialog = Some(Dialog {
            previous,
            focus,
            current,
            stage,
        });
        cx.notify();
    }

    fn set_prompt_stage(&mut self, stage: Stage, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.prompt_links.dialog {
            self.prompt_links.revision += 1;
            dialog.stage = stage;
            window.focus(&dialog.focus, cx);
            cx.notify();
        }
    }

    fn dismiss_prompt_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_links.lookup = None;
        if let Some(dialog) = self.prompt_links.dialog.take() {
            window.focus(dialog.previous.as_ref().unwrap_or(&self.focus), cx);
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.resume_browser_urls(window, cx);
            cx.notify();
        }
    }

    pub(super) fn open_prompt_link_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx
            .new(|cx| InputState::new(window, cx).placeholder("https://app.t3.codes/new?prompt=…"));
        self.begin_prompt_link(Stage::Paste(input.clone()), window, cx);
        if !matches!(&self.prompt_links.dialog, Some(Dialog {stage:Stage::Paste(open),..}) if open == &input)
        {
            return;
        }
        cx.subscribe_in(&input, window, |shell, field, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                shell.read_prompt_field(field, w, cx);
            }
        })
        .detach();
        input.focus_handle(cx).focus(window, cx);
    }

    fn read_prompt_field(
        &mut self,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(&self.prompt_links.dialog, Some(Dialog {stage:Stage::Paste(open),..}) if open == input)
        {
            self.read_prompt_link(&input.read(cx).value(), window, cx);
        }
    }

    pub(crate) fn open_prompt_link(
        &mut self,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt_links.dialog.is_some() {
            return;
        }
        self.begin_prompt_link(Stage::Searching, window, cx);
        if self.prompt_links.dialog.is_some() {
            self.read_prompt_link(input, window, cx);
        }
    }

    pub(super) fn review_thread_reference(
        &mut self,
        sender: &Entity<Chat>,
        link: &LocalThread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt_links.dialog.is_some()
            || self.server_view().is_some()
            || self.chat_in_front(window, cx).as_ref() != Some(sender)
        {
            return;
        }
        self.begin_prompt_link(Stage::Searching, window, cx);
        self.review_prompt_link(Link::Local(link.clone()), Vec::new(), window, cx);
    }

    fn read_prompt_link(&mut self, input: &str, window: &mut Window, cx: &mut Context<Self>) {
        let link = match link::parse(input) {
            Ok(link) => link,
            Err(message) => return self.set_prompt_stage(Stage::Problem(message), window, cx),
        };
        let repo = match &link {
            Link::New { repo, .. } => repo.clone(),
            Link::Pull { pull, .. } => Some(pull.repo.clone()),
            Link::Thread { .. } | Link::Local(_) => None,
        };
        let Some(repo) = repo else {
            return self.review_prompt_link(link, Vec::new(), window, cx);
        };
        self.set_prompt_stage(Stage::Searching, window, cx);
        let revision = self.prompt_links.revision;
        let mut projects: Vec<_> = self
            .spaces
            .iter()
            .filter(|s| s.origin == Origin::Project)
            .map(|s| (s.id(), s.project.root.clone(), s.project.used_ms))
            .collect();
        projects.sort_by_key(|(_, _, used)| std::cmp::Reverse(*used));
        self.prompt_links.lookup = Some(cx.spawn_in(window, async move |this, cx| {
            let mut found = Vec::new();
            for (id, root, _) in projects {
                let origin = cx.background_spawn(async move { checkout(&root) }).await;
                if origin.is_some_and(|origin| repo.matches(&origin)) {
                    found.push(id);
                }
            }
            let _ = this.update_in(cx, |s, w, cx| {
                if s.prompt_links.revision == revision {
                    s.review_prompt_link(link, found, w, cx);
                }
            });
        }));
    }

    fn local_destination(&self, link: &LocalThread, cx: &gpui::App) -> Option<Entity<Chat>> {
        let source = self.prompt_links.dialog.as_ref()?.current.as_ref()?;
        if self.server_view().is_some()
            || self.panel.is_some()
            || self.welcome.is_some()
            || self.open_now().entity_id() != source.entity_id()
        {
            return None;
        }
        let space = &self.spaces[self.active];
        if space_id(&space.project.root) != link.project {
            return None;
        }
        let target = space
            .threads
            .iter()
            .find(|chat| chat.read(cx).id() == link.thread)?;
        (!self.popped(target)
            && source
                .read(cx)
                .allows_thread_link(target.read(cx), link.turn))
        .then(|| target.clone())
    }

    fn review_prompt_link(
        &mut self,
        link: Link,
        matches: Vec<EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = &self.prompt_links.dialog else {
            return;
        };
        let mut choices = Vec::new();
        let mut notice = None;
        let mut model = None;
        let mut existing = None;
        let scratch_first = matches!(&link, Link::New { repo: None, .. });
        let projects = || {
            matches
                .iter()
                .filter_map(|&id| self.find(id))
                .map(|i| &self.spaces[i])
        };
        let (subject, prompt) = match link {
            Link::Local(link) => {
                let subject = match link.turn {
                    Some(turn) => format!("Turn {turn} · {}", link.thread),
                    None => link.thread.clone(),
                };
                if let Some(chat) = self.local_destination(&link, cx) {
                    let title = chat.read(cx).summary().title;
                    let label = match link.turn {
                        Some(turn) => format!("Open turn {turn} in {title}"),
                        None => format!("Open {title}"),
                    };
                    choices.push(Choice {
                        target: Target::Local(chat, link),
                        label,
                        selector: "prompt-current",
                    });
                } else {
                    notice = Some("This link isn’t available from the current conversation.");
                }
                (subject, None)
            }
            Link::New { prompt, repo, hint } => {
                model = hint.map(|hint| {
                    let selected = models::selection(&hint, cx.global::<Catalog>());
                    (hint, selected)
                });
                if let Some(repo) = repo {
                    if let Some(space) = projects().next() {
                        choices.push(Choice {
                            target: Target::Project(space.id()),
                            label: format!("New draft in {}", space.project.name()),
                            selector: "prompt-project",
                        });
                    } else {
                        notice = Some(
                            "This repository isn’t open in Globe. You can use the prompt without a project.",
                        );
                    }
                    (repo.name(), Some(prompt))
                } else {
                    existing = dialog.current.clone();
                    ("New prompt".to_owned(), Some(prompt))
                }
            }
            Link::Pull { pull, prompt } => {
                let subject = format!("{} · #{}", pull.repo.name(), pull.number);
                existing = projects()
                    .flat_map(|s| &s.threads)
                    .filter(|chat| {
                        let summary = chat.read(cx).summary();
                        summary.visibility != Visibility::Archived
                            && summary.pull.is_some_and(|pr| pr.number == pull.number)
                    })
                    .max_by_key(|chat| chat.read(cx).summary().used_ms)
                    .cloned();
                let prompt = if existing.is_none() {
                    notice = Some(
                        "No open thread matches this pull request. A new draft won’t check out its branch.",
                    );
                    if let Some(space) = projects().next() {
                        choices.push(Choice {
                            target: Target::Project(space.id()),
                            label: format!("New draft in {}", space.project.name()),
                            selector: "prompt-project",
                        });
                    }
                    Some(prompt.unwrap_or_else(|| Prompt {
                        text: pull.url(),
                        hidden: 0,
                    }))
                } else {
                    prompt
                };
                (subject, prompt)
            }
            Link::Thread {
                environment,
                thread,
                prompt,
            } => {
                if let Some(remote) =
                    self.linked_server_thread(&environment, &thread, prompt.is_some(), cx)
                {
                    choices.push(Choice {
                        label: format!("Open {}", remote.title),
                        target: Target::Remote(remote),
                        selector: "prompt-server",
                    });
                } else {
                    existing = self
                        .spaces
                        .iter()
                        .filter(|space| space_id(&space.project.root) == environment)
                        .flat_map(|s| &s.threads)
                        .find(|chat| {
                            chat.read(cx).id() == thread
                                && chat.read(cx).summary().visibility != Visibility::Archived
                        })
                        .cloned();
                    if existing.is_none() {
                        notice = Some(
                            "This thread isn’t available in a connected environment. Check the server and your access.",
                        );
                    }
                }
                (format!("{environment} · {thread}"), prompt)
            }
        };
        if let Some(chat) = existing {
            let current = dialog.current.as_ref() == Some(&chat);
            let original = chat.read(cx).stash_draft(cx);
            if prompt.is_none() || original.is_ok() {
                let label = if current {
                    "Use current thread".to_owned()
                } else {
                    format!("Open {}", chat.read(cx).summary().title)
                };
                choices.push(Choice {
                    label,
                    target: Target::Chat(chat, original.unwrap_or_default()),
                    selector: "prompt-current",
                });
            } else {
                notice = Some(
                    "This composer is busy. Finish the pending action before opening the link here.",
                );
            }
        }
        if prompt.is_some() {
            choices.insert(
                if scratch_first { 0 } else { choices.len() },
                Choice {
                    target: Target::Scratch,
                    label: "Use without a project".into(),
                    selector: "prompt-scratch",
                },
            );
        }
        let review = Review {
            subject,
            notice,
            prompt,
            model,
            choices,
        };
        self.set_prompt_stage(Stage::Review(Rc::new(review), None), window, cx);
    }

    fn accept_prompt_link(
        &mut self,
        (revision, index): &(Serial, Serial),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt_links.revision != revision.0
            || self.question.is_some()
            || self.importing.is_some()
            || self.editor.is_some()
        {
            return;
        }
        let Some(Dialog {
            stage: Stage::Review(review, confirm),
            ..
        }) = &self.prompt_links.dialog
        else {
            return;
        };
        let review = review.clone();
        let Some(choice) = review.choices.get(index.0) else {
            return;
        };
        if let Some(selected) = confirm
            && *selected != index.0
        {
            return;
        }
        if confirm.is_none() && review.prompt.is_some() && choice.draft().is_some() {
            return self.set_prompt_stage(Stage::Review(review, Some(index.0)), window, cx);
        }
        if !self.apply_prompt_link(&review, &choice.target, window, cx) {
            self.set_prompt_stage(
                Stage::Problem(
                    "The destination, model or draft changed. Open the link again to review it.",
                ),
                window,
                cx,
            );
        } else {
            self.prompt_links.dialog = None;
            self.prompt_links.lookup = None;
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.resume_browser_urls(window, cx);
            cx.notify();
        }
    }

    fn apply_prompt_link(
        &mut self,
        review: &Review,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = review.prompt.as_ref().map(|p| p.text.as_str());
        if let Target::Local(chat, link) = target {
            if text.is_some() || self.local_destination(link, cx).as_ref() != Some(chat) {
                return false;
            }
            self.open_thread(chat, window, cx);
            if self.open_now().entity_id() != chat.entity_id() {
                return false;
            }
            if let Some(turn) = link.turn {
                chat.update(cx, |chat, cx| chat.show_turn(turn, window, cx));
            }
            return true;
        }
        if let Target::Remote(remote) = target {
            return self.open_linked_server_thread(remote, text, window, cx);
        }
        if let Target::Chat(chat, before) = target
            && (self.welcome.is_some()
                || !self.spaces.iter().any(|s| s.threads.contains(chat))
                || chat.read(cx).summary().visibility == Visibility::Archived
                || (text.is_some() && chat.read(cx).stash_draft(cx).as_ref() != Ok(before)))
        {
            return false;
        }
        let model = if let Some((hint, shown)) = &review.model {
            if *shown != models::selection(hint, cx.global::<Catalog>()) {
                return false;
            }
            shown.model.clone()
        } else {
            None
        };
        if self.server_view().is_some() {
            self.switch_environment(window, cx);
            if self.server_view().is_some() {
                return false;
            }
        }
        match target {
            Target::Scratch => {
                if self.making_scratch {
                    return false;
                }
                let mut record = Record::new(Default::default());
                record.draft = text.unwrap_or_default().to_owned();
                record.model = model;
                self.new_scratch_with(Some(record), window, cx);
            }
            Target::Project(id) => {
                let Some(i) = self.find(*id) else {
                    return false;
                };
                if self.welcome.is_some() || self.spaces[i].origin != Origin::Project {
                    return false;
                }
                let mut record = self.spaces[i].project.new_thread();
                record.draft = text.unwrap_or_default().to_owned();
                record.model = model;
                let chat = self.list_first(i, record, window, cx);
                self.open_thread(&chat, window, cx);
            }
            Target::Chat(chat, before) => {
                self.open_thread(chat, window, cx);
                if let Some(text) = text {
                    if self.open_now().entity_id() != chat.entity_id()
                        || chat.read(cx).stash_draft(cx).as_ref() != Ok(before)
                    {
                        return false;
                    }
                    let message = Message {
                        text: text.to_owned(),
                        pictures: before.pictures.clone(),
                    };
                    chat.update(cx, |chat, cx| {
                        chat.replace_stash_draft(message, window, cx);
                        chat.focus_draft(window, cx);
                    });
                }
            }
            Target::Local(..) | Target::Remote(_) => unreachable!(),
        }
        true
    }
}
