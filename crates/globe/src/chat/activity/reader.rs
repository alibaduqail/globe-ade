//! One polite live region per window. Read the actual session before the
//! transcript hides any work. Only a later block proves a message was interim.
use super::{Announcements, Preferences};
use crate::chat::{Chat, State};
use globe_core::{
    readable::{line, step, visible},
    session::{Ask, BlockId, BlockState, ItemContent, TurnState},
};
use gpui::{prelude::*, *};

#[derive(Default, PartialEq)]
enum Phase {
    Working,
    Approval(String),
    Input(String),
    Failed,
    Stopped,
    #[default]
    Idle,
}

impl Phase {
    fn prefix(&self) -> Option<&'static str> {
        match self {
            Self::Working => Some("Working"),
            Self::Approval(_) => Some("Needs approval"),
            Self::Input(_) => Some("Needs your input"),
            Self::Failed | Self::Stopped | Self::Idle => None,
        }
    }

    fn announcement(&self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Failed => "Turn failed",
            _ => self.prefix().unwrap_or("Done"),
        }
    }
}

#[derive(PartialEq)]
enum MessageId {
    Local(usize, BlockId),
    Connected(String),
}

pub(crate) struct Reading<'a> {
    prefs: Preferences,
    previous: Option<&'a MessageId>,
}

pub(crate) struct Progress {
    thread: (Option<String>, String),
    title: Option<String>,
    phase: Phase,
    newest: Option<MessageId>,
    messages: Vec<String>,
    step: Option<String>,
}

fn bounded(text: &str, limit: usize, suffix: &str) -> String {
    let end = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(i, _)| i);
    let spoken = visible(&text[..end]);
    let mut spoken = spoken.split_whitespace().collect::<Vec<_>>().join(" ");
    if end < text.len() {
        spoken.push_str(suffix);
    }
    spoken
}

fn title(phase: &Phase, thread: &str, project: &str) -> String {
    let thread = line(thread);
    let project = line(project);
    phase
        .prefix()
        .into_iter()
        .chain([thread.as_str(), project.as_str(), "Globe ADE"])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Chat {
    pub(crate) fn progress(&self, project: &str, reading: Reading<'_>) -> Progress {
        let prefs = reading.prefs;
        self.thread.read(|thread| {
            let record = thread.record();
            let session = &record.session;
            let phase = match thread.state() {
                State::Waiting => match session.requests().first() {
                    Some(request) => {
                        let key = format!("{}:{}", request.opened_at, request.id.as_str());
                        match request.ask {
                            Ask::Permission { .. } => Phase::Approval(key),
                            Ask::Question { .. } => Phase::Input(key),
                        }
                    }
                    None => Phase::Working,
                },
                State::Preparing(_) | State::Running | State::Stopping => Phase::Working,
                State::Failed | State::CutOff | State::Error => Phase::Failed,
                State::Stopped => Phase::Stopped,
                _ => Phase::Idle,
            };
            let mut progress = Progress {
                thread: (None, self.id().to_owned()),
                title: prefs
                    .window_title
                    .then(|| title(&phase, &record.title, project)),
                phase,
                newest: None,
                messages: Vec::new(),
                step: None,
            };
            if prefs.announcements != Announcements::Status
                && let Some(turn) = session.turns().last()
                && matches!(turn.state, TurnState::Running { .. })
                && let Some((last, earlier)) = turn.items.split_last()
            {
                for item in earlier.iter().rev() {
                    if let ItemContent::Text(text) = &item.content
                        && item.state == BlockState::Completed
                        && !text.trim().is_empty()
                        && !progress.add_message(
                            &reading,
                            MessageId::Local(session.turns().len(), item.block),
                            text,
                        )
                    {
                        break;
                    }
                }
                if prefs.announcements == Announcements::Everything
                    && progress.phase == Phase::Working
                {
                    progress.step = match &last.content {
                        ItemContent::Thinking(_) => Some("Thinking".into()),
                        ItemContent::ToolCall(call) if call.result.is_none() && !call.refused() => {
                            Some(bounded(
                                &step(turn, &[&thread.working_directory()]),
                                120,
                                "…",
                            ))
                        }
                        _ => None,
                    };
                }
            }
            progress
        })
    }

    pub(crate) fn window_announcements(
        &self,
        project: &str,
        default_title: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Stateful<Div>> {
        announce(default_title, window, cx, |reading, _, _| {
            Some(self.progress(project, reading))
        })
    }
}

impl Progress {
    // Scan newest first, stopping at the last delivered message. A single
    // provider update can complete several messages between rendered frames.
    fn add_message(&mut self, reading: &Reading<'_>, id: MessageId, text: &str) -> bool {
        let known = reading.previous == Some(&id);
        self.newest.get_or_insert(id);
        if !known {
            self.messages
                .push(bounded(text, 2000, " More in the thread."));
        }
        !known
    }

    pub(crate) fn connected(
        environment: &str,
        project: &str,
        summary: &t3_client::ThreadSummary,
        thread: &t3_client::Thread,
        reading: Reading<'_>,
    ) -> Self {
        let prefs = reading.prefs;
        let phase = if let Some(approval) = thread.approvals.first() {
            Phase::Approval(approval.id.clone())
        } else if let Some(question) = thread.questions.first() {
            Phase::Input(question.request_id.clone())
        } else if summary.active_run_id.is_some() {
            Phase::Working
        } else {
            match summary.status.as_str() {
                "failed" | "error" => Phase::Failed,
                "interrupted" | "cancelled" => Phase::Stopped,
                _ => Phase::Idle,
            }
        };
        let mut progress = Self {
            thread: (Some(environment.to_owned()), thread.id.clone()),
            title: prefs
                .window_title
                .then(|| title(&phase, &summary.title, project)),
            phase,
            newest: None,
            messages: Vec::new(),
            step: None,
        };
        if prefs.announcements != Announcements::Status
            && let Some(run) = summary.active_run_id.as_deref()
        {
            let work = thread
                .activity
                .iter()
                .rev()
                .find(|item| item.run_id.as_deref() == Some(run) && item.is_tool());
            let mut later_reply = false;
            for m in thread
                .messages
                .iter()
                .rev()
                .take_while(|m| m.role != "user")
                .filter(|m| m.role == "assistant" && m.run_id.as_deref() == Some(run))
            {
                let followed = later_reply
                    || work
                        .and_then(|w| w.ordinal)
                        .zip(m.item.ordinal)
                        .is_some_and(|(step, reply)| step > reply);
                later_reply |= m.item.phase != t3_client::MessagePhase::Async;
                let interim = match m.item.phase {
                    t3_client::MessagePhase::Async | t3_client::MessagePhase::Interim => true,
                    t3_client::MessagePhase::Unspecified => followed,
                    t3_client::MessagePhase::Final | t3_client::MessagePhase::Unfinished => false,
                };
                if interim
                    && m.complete()
                    && !m.text.trim().is_empty()
                    && !progress.add_message(&reading, MessageId::Connected(m.id.clone()), &m.text)
                {
                    break;
                }
            }
            if prefs.announcements == Announcements::Everything && progress.phase == Phase::Working
            {
                progress.step = work
                    .filter(|item| item.status == "running")
                    .map(|item| bounded(&item.label, 120, "…"));
            }
        }
        progress
    }
}

#[derive(Default)]
struct Reader {
    title: Option<String>,
    thread: Option<(Option<String>, String)>,
    level: Announcements,
    phase: Phase,
    message: Option<MessageId>,
    step: Option<String>,
    status: Option<&'static str>,
    detail: Option<String>,
    // AccessKit reports a value change only when the text differs. Consecutive
    // requests or messages can have identical words, so alternate their nodes.
    status_slot: bool,
    detail_slot: bool,
}

impl Reader {
    fn update(&mut self, mut progress: Progress, level: Announcements) {
        let continuing = self.thread.as_ref() == Some(&progress.thread) && self.level == level;
        let changed = self.phase != progress.phase;
        if !continuing || changed {
            self.status_slot = !self.status_slot;
            self.status = (continuing
                && (self.phase.prefix().is_some() || progress.phase.prefix().is_some()))
            .then(|| progress.phase.announcement());
            self.detail = None;
        }
        if continuing && progress.phase.prefix().is_some() {
            progress.messages.reverse();
            if self.step != progress.step {
                progress.messages.extend(progress.step.iter().cloned());
                self.detail = None;
            }
            if !progress.messages.is_empty() {
                self.detail_slot = !self.detail_slot;
                self.detail = Some(progress.messages.join(". "));
            }
        }
        self.thread = Some(progress.thread);
        self.phase = progress.phase;
        self.level = level;
        self.message = progress.newest;
        self.step = progress.step;
    }

    fn region(&self) -> Stateful<Div> {
        let status = self.status;
        let detail = self.detail.clone();
        let status_key = ("status", self.status_slot);
        let detail_key = ("detail", self.detail_slot);
        div()
            .id("chat-announcements")
            .absolute()
            .role(Role::Group)
            .a11y_synthetic_children(move |tree| {
                for (key, text) in [(status_key, status), (detail_key, detail.as_deref())] {
                    if let Some(text) = text {
                        let mut node = accesskit::Node::new(Role::Status);
                        node.set_live(accesskit::Live::Polite);
                        node.set_value(text);
                        tree.push_child(tree.synthetic_node_id(key), node);
                    }
                }
            })
    }
}

pub(crate) fn announce(
    base: &str,
    window: &mut Window,
    cx: &mut App,
    read: impl FnOnce(Reading<'_>, &Window, &App) -> Option<Progress>,
) -> Option<Stateful<Div>> {
    let reader = window.use_keyed_state("chat-reader", cx, |_, _| Reader::default());
    let mut prefs = Preferences::get(cx);
    let active = window.is_a11y_active();
    if !active {
        prefs.announcements = Announcements::Status;
    }
    let progress = if active || prefs.window_title {
        read(
            Reading {
                prefs,
                previous: reader.read(cx).message.as_ref(),
            },
            window,
            cx,
        )
    } else {
        None
    };
    reader.update(cx, |reader, _| {
        let title = progress
            .as_ref()
            .and_then(|p| p.title.as_deref())
            .unwrap_or(base);
        if reader.title.as_deref() != Some(title) {
            window.set_window_title(title);
            reader.title = Some(title.to_owned());
        }
        let Some(progress) = progress.filter(|_| active) else {
            reader.thread = None;
            return None;
        };
        reader.update(progress, prefs.announcements);
        Some(reader.region())
    })
}
