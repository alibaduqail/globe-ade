//! One local thread owns the panel. A server path never selects a local checkout or login.
mod editor;
mod filters;
mod saved;
#[cfg(test)]
mod tests;
mod view;

use super::{Origin, Panel, Shell};
use crate::{
    glyph,
    press::{Fixed, Serial},
    ui::{self, button},
};
use editor::Editor;
use filters::Controls;
use globe_core::{
    git::{
        Stop, Workspace,
        issues::{
            Change, Client, Detail, Fields, Filter, Host, Involvement, Issue, Page, Review, Sort,
            State,
        },
    },
    readable::visible,
};
use globe_engine::{
    engine::ThreadHandle,
    links::{Edit, Item, Kind},
    thread::{Action, Refusal},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use saved::Views;
use std::path::Path;
use view::{column, hint, row};

const PAGE: usize = 25;

#[derive(Clone, PartialEq, Eq)]
struct Subject {
    chat: EntityId,
    selected: EntityId,
    thread: String,
    workspace: Workspace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Open,
    Search,
    Read,
    Review,
    Publish,
    Save,
}

impl Job {
    fn writing(self) -> bool {
        matches!(self, Self::Publish | Self::Save)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Open => "Checking this repository…",
            Self::Search => "Searching issues…",
            Self::Read => "Loading issue…",
            Self::Review => "Checking the repository and account…",
            Self::Publish => "Sending the reviewed change…",
            Self::Save => "Saving views…",
        }
    }
}

struct Listing {
    filter: Filter,
    page: u32,
    results: Page,
}

#[derive(Default)]
pub(super) struct Issues {
    opening: Option<EntityId>,
    subject: Option<Subject>,
    client: Option<Client>,
    revision: usize,
    pending: Option<(Job, Stop)>,
    controls: Option<Controls>,
    views: Option<Views>,
    views_error: Option<String>,
    listing: Option<Listing>,
    detail: Option<(u32, Detail)>,
    editor: Option<Editor>,
    review: Option<Review>,
    error: Option<String>,
    notice: Option<String>,
    #[cfg(test)]
    program: Option<std::path::PathBuf>,
}

impl Issues {
    fn busy(&self) -> bool {
        self.pending.is_some()
    }
    fn issue(&self) -> Option<&Issue> {
        self.detail.as_ref().map(|(_, d)| &d.issue)
    }
    fn writing(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(kind, _)| kind.writing())
    }
    fn bump(&mut self) -> Serial {
        self.revision = self.revision.wrapping_add(1);
        Serial(self.revision)
    }
}

impl Shell {
    fn issue_subject(&self, pane: Option<EntityId>, cx: &App) -> Option<Subject> {
        let space = self.spaces.get(self.active)?;
        if self.placeholder || space.origin != Origin::Project || self.server_view().is_some() {
            return None;
        }
        let selected = space.threads.get(space.selected)?;
        let chat = match pane {
            Some(id) => space.threads.iter().find(|chat| chat.entity_id() == id)?,
            None => selected,
        };
        let thread = chat.read(cx).id().to_owned();
        let workspace = self.engine.thread(&thread)?.read(|t| t.workspace())?;
        Some(Subject {
            chat: chat.entity_id(),
            selected: selected.entity_id(),
            thread,
            workspace,
        })
    }

    fn issue_current(&self, cx: &App) -> bool {
        self.panel == Some(Panel::Issues)
            && self.profile.is_none()
            && self.issues.subject.as_ref().is_some_and(|target| {
                self.issue_subject(Some(target.chat), cx).as_ref() == Some(target)
            })
    }

    fn issue_thread(&self, cx: &App) -> Option<ThreadHandle> {
        if !self.issue_current(cx) {
            return None;
        }
        self.engine.thread(&self.issues.subject.as_ref()?.thread)
    }

    pub(super) fn close_issues(&mut self) {
        if self.panel != Some(Panel::Issues) {
            return;
        }
        self.issues.review = None;
        if self.issues.writing() {
            return;
        }
        if let Some((_, stop)) = self.issues.pending.take() {
            stop.now();
        }
        self.issues.bump();
        if self.issues.editor.is_none() {
            self.issues.detail = None;
            self.issues.listing = None;
            self.issues.controls = None;
        }
    }

    pub(super) fn show_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Capture the pane before entering Settings moves focus to the panel.
        if self.panel == Some(Panel::Issues) && self.profile.is_none() {
            return;
        }
        self.issues.opening = Some(self.focused_chat(window, cx).entity_id());
        self.open_panel(Panel::Issues, window, cx);
    }

    pub(super) fn open_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.issues.opening.take();
        let subject = self.issue_subject(pane, cx);
        if self.issues.writing() {
            cx.notify();
            return;
        }
        if self.issues.subject == subject && self.issues.editor.is_some() {
            cx.notify();
            return;
        }
        self.close_issues();
        self.issues = Issues {
            subject: subject.clone(),
            revision: self.issues.revision,
            #[cfg(test)]
            program: self.issues.program.clone(),
            ..Default::default()
        };
        let Some(subject) = subject else {
            self.issues.error = Some("Open a local project thread to browse its issues.".into());
            cx.notify();
            return;
        };
        let controls = Controls::new(window, cx);
        self.issues.controls = Some(controls);
        let root = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned);
        #[cfg(test)]
        let program = self.issues.program.clone();
        self.issue_job(
            Job::Open,
            move |_| {
                #[cfg(test)]
                let client = Client::with_program(
                    &subject.workspace,
                    program.ok_or("A tracker fixture is required.")?,
                )?;
                #[cfg(not(test))]
                let client = Client::open(&subject.workspace)?;
                let views = root
                    .as_deref()
                    .ok_or_else(|| "Save views after setting up a local profile.".to_owned())
                    .and_then(|root| Views::load(root, client.target()));
                Ok((client, views))
            },
            |s, (client, views), cx| {
                s.issues.client = Some(client);
                match views {
                    Ok(views) => s.issues.views = Some(views),
                    Err(why) => s.issues.views_error = Some(why),
                }
                s.list_issues(Filter::default(), 1, cx);
            },
            cx,
        );
    }

    fn issue_job<T: Send + 'static>(
        &mut self,
        kind: Job,
        work: impl FnOnce(&Stop) -> Result<T, String> + Send + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.issues.busy() || !self.issue_current(cx) {
            return;
        }
        let revision = self.issues.bump();
        let stop = Stop::default();
        self.issues.pending = Some((kind, stop.clone()));
        self.issues.error = None;
        self.page_scroll.set_offset(Point::default());
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { work(&stop) }).await;
            let _ = this.update(cx, |s, cx| {
                if s.issues.revision != revision.0 {
                    return;
                }
                s.issues.pending = None;
                if !kind.writing() && !s.issue_current(cx) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(value) => apply(s, value, cx),
                    Err(error) => s.issues.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn list_issues(&mut self, filter: Filter, page: u32, cx: &mut Context<Self>) {
        let Some(client) = self.issues.client.clone() else {
            return;
        };
        self.issue_job(
            Job::Search,
            move |stop| {
                let results = client.list(&filter, page, PAGE, stop)?;
                Ok(Listing {
                    filter,
                    page,
                    results,
                })
            },
            |s, list, _| {
                s.issues.detail = None;
                s.issues.listing = Some(list);
            },
            cx,
        );
    }

    fn read_issue(&mut self, number: u64, page: u32, cx: &mut Context<Self>) {
        let Some(client) = self.issues.client.clone() else {
            return;
        };
        self.issue_job(
            Job::Read,
            move |stop| client.read(number, page, stop),
            move |s, detail, _| {
                s.issues.detail = Some((page, detail));
            },
            cx,
        );
    }

    fn back_to_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.issues.busy() {
            return;
        }
        self.issues.detail = None;
        self.issues.error = None;
        self.issues.notice = None;
        self.issues.bump();
        self.page_scroll.set_offset(Point::default());
        if let Some(controls) = &self.issues.controls {
            controls.clear_direct_lookup(window, cx);
        }
        if self.issues.listing.is_none() {
            self.search_issues(cx);
        }
        cx.notify();
    }

    fn link_issue(&mut self, url: &str, link: bool, cx: &mut Context<Self>) {
        if self.issues.busy() || self.issues.issue().is_none_or(|i| i.url != url) {
            return;
        }
        let Some(thread) = self.issue_thread(cx) else {
            return;
        };
        let Ok(item) = Item::parse(Kind::Issue, url) else {
            return;
        };
        let allowed = thread.read(|t| {
            t.open()
                && t.record().delegation().is_none()
                && t.record().board_agent().is_none()
                && t.links().iter().any(|v| v.same(&item)) != link
        });
        if !allowed {
            return;
        }
        let urls = vec![item.url];
        let edit = if link {
            Edit::Link {
                kind: Kind::Issue,
                urls,
            }
        } else {
            Edit::Unlink {
                kind: Kind::Issue,
                urls,
            }
        };
        self.issues.notice = None;
        self.issues.error = match thread.desk(Action::Links(Box::new(edit))) {
            Ok(_) => None,
            Err(Refusal::Failed(why)) => Some(why),
            Err(_) => Some("Reopen this thread to change its links.".into()),
        };
        cx.notify();
    }
}
