//! The owner reviews what suggestion guests queued. Only a click here sends one.
use super::{CopyItem, Pairing, Panel, Serial, Shell, State, view::detail};
use crate::{
    press::Subject,
    ui::{self, button, pt},
};
use globe_host::service::{AuthAction, AuthResult, Suggestion, SuggestionState, manage_auth};
use gpui::{prelude::*, *};
use std::{path::PathBuf, time::Duration};

const POLL: Duration = Duration::from_secs(2);
const RECENT: usize = 3;

#[derive(Default)]
pub(super) struct Suggestions {
    list: Vec<Suggestion>,
    poll: Option<Task<()>>,
    reviewing: Option<Task<()>>,
    failed: Option<String>,
}

impl Suggestions {
    pub(super) fn pending(&self) -> usize {
        self.list
            .iter()
            .filter(|s| s.state == SuggestionState::Pending)
            .count()
    }
}

#[cfg(test)]
impl Suggestions {
    pub(super) fn copy_of(other: &Self) -> Self {
        Self {
            list: other.list.clone(),
            ..Self::default()
        }
    }

    pub(super) fn id_of(&self, text: &str) -> Option<String> {
        self.list
            .iter()
            .find(|s| s.text == text)
            .map(|s| s.id.clone())
    }

    pub(super) fn state_of(&self, text: &str) -> Option<SuggestionState> {
        self.list.iter().find(|s| s.text == text).map(|s| s.state)
    }
}

/// The chat that was open when the button went down.
#[derive(Clone, Copy, Hash, PartialEq)]
struct Invite {
    share: Serial,
    thread: uuid::Uuid,
}

impl Subject for Invite {}

/// The exact text that was on screen when the button went down.
#[derive(Clone, Hash, PartialEq)]
struct Shown {
    share: Serial,
    id: String,
    digest: String,
}

impl Subject for Shown {}

fn outcome(suggestion: &Suggestion) -> String {
    let reason = match suggestion.reason.as_deref() {
        Some("stale") => " because the chat’s model or approvals changed",
        Some("missing") => " because the chat is no longer shared",
        Some("busy") => " because the chat was busy",
        Some(_) => ". Check the chat before asking again",
        None => "",
    };
    match suggestion.state {
        SuggestionState::Pending => "Waiting for you".into(),
        SuggestionState::Sending => "Sending…".into(),
        SuggestionState::Sent => "Sent".into(),
        SuggestionState::Queued => "Sent after the current reply".into(),
        SuggestionState::Declined => "Declined".into(),
        SuggestionState::Withdrawn => "Withdrawn by the guest".into(),
        SuggestionState::Expired => "Expired".into(),
        SuggestionState::Revoked => "Ended with the guest’s access".into(),
        SuggestionState::Failed => format!("Not sent{reason}"),
    }
}

impl Shell {
    /// Follow the host's suggestions until this share ends. Redraw only on a change.
    pub(super) fn watch_suggestions(
        &mut self,
        share: usize,
        (data, build): (PathBuf, String),
        cx: &mut Context<Self>,
    ) {
        self.sharing.suggestions.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let (path, linked) = (data.clone(), build.clone());
                let result = cx
                    .background_spawn(async move {
                        manage_auth(&path, &linked, AuthAction::Suggestions)
                    })
                    .await;
                let current = this.update(cx, |shell, cx| {
                    if shell.sharing.generation != share {
                        return false;
                    }
                    if let Ok(AuthResult::Suggestions(list)) = result
                        && shell.sharing.suggestions.list != list
                    {
                        shell.sharing.suggestions.list = list;
                        cx.notify();
                    }
                    true
                });
                if !matches!(current, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    fn suggestion_target(&self, cx: &App) -> Option<(uuid::Uuid, String)> {
        let grant = self.sharing.pinned()?;
        let space = &self.spaces[self.active];
        if space.id() != grant.space || space.project.root != grant.root {
            return None;
        }
        let chat = space.threads.get(space.selected)?.read(cx);
        let thread = uuid::Uuid::try_parse(chat.id()).ok()?;
        let (title, unsent) = chat.with_summary(|s| (s.title.to_string(), s.unsent));
        (!unsent).then_some((thread, title))
    }

    fn review_suggestion(&mut self, shown: &Shown, send: bool, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::LocalServer)
            || self.sharing.generation != shown.share.0
            || self.sharing.suggestions.reviewing.is_some()
            || !self.sharing.suggestions.list.iter().any(|s| {
                s.id == shown.id && s.digest == shown.digest && s.state == SuggestionState::Pending
            })
        {
            return;
        }
        let State::Serving { grant, .. } = &self.sharing.state else {
            return;
        };
        let Some((data, build)) = grant.host.clone() else {
            return;
        };
        if !self.share_target_open(grant) {
            return;
        }
        let action = AuthAction::Review {
            id: shown.id.clone(),
            digest: shown.digest.clone(),
            send,
        };
        let share = shown.share.0;
        self.sharing.suggestions.failed = None;
        self.sharing.suggestions.reviewing = Some(cx.spawn(async move |this, cx| {
            let (reviewed, list) = cx
                .background_spawn(async move {
                    let reviewed = manage_auth(&data, &build, action).map(|_| ());
                    (
                        reviewed,
                        manage_auth(&data, &build, AuthAction::Suggestions),
                    )
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.sharing.generation != share {
                    return;
                }
                let suggestions = &mut shell.sharing.suggestions;
                suggestions.reviewing = None;
                suggestions.failed = reviewed.err();
                if let Ok(AuthResult::Suggestions(list)) = list {
                    suggestions.list = list;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn suggestions_section(&self, id: Serial, cx: &Context<Self>) -> Div {
        let suggestions = &self.sharing.suggestions;
        let target = self.suggestion_target(cx);
        let link = match &target {
            Some((_, title)) => format!("Copy suggestion link for {title}"),
            None => "Copy suggestion link".into(),
        };
        let invite = button("local-server-suggest", link)
            .when(target.is_none(), |b| {
                b.off("Open a sent chat in this project first.")
            })
            .when(self.sharing.issuing.is_some(), |b| {
                b.off("Creating a link…")
            })
            .acts_on(Invite {
                share: id,
                thread: target.map_or_else(uuid::Uuid::nil, |(thread, _)| thread),
            })
            .on_click(cx.listener(|shell, invite: &Invite, _, cx| {
                let item = CopyItem::Pair(Pairing::Suggestions(invite.thread));
                shell.copy_local_server(invite.share, item, cx);
            }));
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .mt(px(8.))
                    .child("Guest suggestions"),
            )
            .child(detail(
                "For 15 minutes, guests can read conversations across the project and suggest messages for this chat only. Use Manual approvals. Only you can send a suggestion to the agent.",
            ))
            .child(div().flex().flex_wrap().gap(px(8.)).child(invite));
        let (open, done): (Vec<_>, Vec<_>) = suggestions
            .list
            .iter()
            .partition(|s| matches!(s.state, SuggestionState::Pending | SuggestionState::Sending));
        for suggestion in open {
            let pending = suggestion.state == SuggestionState::Pending;
            let shown = Shown {
                share: id,
                id: suggestion.id.clone(),
                digest: suggestion.digest.clone(),
            };
            let busy = suggestions.reviewing.is_some();
            let decide = |selector: String, label: &'static str, send: bool| {
                button(SharedString::from(selector), label)
                    .when(!pending, |b| b.off("Sending…"))
                    .when(busy, |b| b.off("Saving your choice…"))
                    .acts_on(shown.clone())
                    .on_click(cx.listener(move |shell, shown: &Shown, _, cx| {
                        shell.review_suggestion(shown, send, cx)
                    }))
            };
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(ui::BORDER)
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "local-server-suggestion-{}",
                                suggestion.id
                            )))
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .text_size(pt(13.))
                            .child(suggestion.text.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(detail(outcome(suggestion)).mr_auto())
                            .child(
                                decide(
                                    format!("local-server-decline-{}", suggestion.id),
                                    "Decline",
                                    false,
                                )
                                .name("Decline this suggestion"),
                            )
                            .child(
                                decide(
                                    format!("local-server-send-{}", suggestion.id),
                                    "Send",
                                    true,
                                )
                                .main()
                                .name("Send this suggestion to the agent"),
                            ),
                    ),
            );
        }
        for suggestion in done.into_iter().take(RECENT) {
            let first = suggestion.text.lines().next().unwrap_or_default();
            section = section.child(
                detail(format!("{}: {first}", outcome(suggestion)))
                    .truncate()
                    .when(suggestion.state == SuggestionState::Failed, |d| {
                        d.text_color(ui::DANGER)
                    }),
            );
        }
        if let Some(failed) = &suggestions.failed {
            section = section.child(detail(failed.clone()).text_color(ui::DANGER));
        }
        section
    }
}

#[cfg(test)]
mod tests {
    use super::{Suggestion, SuggestionState, Suggestions, outcome};

    fn suggestion(state: SuggestionState, reason: Option<&str>) -> Suggestion {
        Suggestion {
            id: uuid::Uuid::new_v4().to_string(),
            thread_id: uuid::Uuid::new_v4().to_string(),
            text: "Run the Linux tests".into(),
            digest: "0".repeat(64),
            guest: uuid::Uuid::new_v4().to_string(),
            created_at: "2027-01-01T10:00:00.000Z".into(),
            expires_at: "2027-01-01T10:15:00.000Z".into(),
            state,
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn each_outcome_says_whether_the_agent_got_the_text() {
        use SuggestionState::*;
        let said = |state, reason| outcome(&suggestion(state, reason));
        assert_eq!(said(Sent, None), "Sent");
        assert_eq!(said(Queued, None), "Sent after the current reply");
        assert_eq!(
            said(Failed, Some("stale")),
            "Not sent because the chat’s model or approvals changed"
        );
        assert_eq!(
            said(Failed, Some("unknown")),
            "Not sent. Check the chat before asking again"
        );
        let waiting = Suggestions {
            list: vec![suggestion(Pending, None), suggestion(Sending, None)],
            ..Default::default()
        };
        assert_eq!(waiting.pending(), 1);
    }
}
