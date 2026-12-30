//! Engine state as protocol messages, and back. Nothing here holds a thread's
//! lock: the caller clones what it needs first.

use globe_core::{
    runtime::Permissions,
    session::{self, Ask, BlockState, ItemContent, ToolInput, TurnState},
};
use globe_engine::{
    accounts::Provider,
    engine::{self, Accepted, Listed, Rejection, Verdict},
    models::{self, Catalog, Model},
    thread::{self, Change},
};
use globe_protocol as protocol;
use protocol::{
    Body, ErrorCode, Response,
    limits::{OLDER_TOOL_TEXT_BYTES, SNAPSHOT_BYTES, TOOL_TEXT_BYTES},
};
use std::{collections::HashSet, fmt::Write};

/// An id or a word the protocol accepts, or nothing.
fn word<T: TryFrom<String>>(text: &str) -> Option<T> {
    T::try_from(text.to_owned()).ok()
}

/// Turns go by position, which never changes. The first one is `1`.
pub(crate) fn turn_id(position: usize) -> Option<protocol::TurnId> {
    word(&(position + 1).to_string())
}

pub(crate) fn position(turn: &protocol::TurnId) -> Option<usize> {
    turn.as_str().parse::<usize>().ok()?.checked_sub(1)
}

fn item_id(block: session::BlockId) -> Option<protocol::ItemId> {
    // A block id is a plain number that only its own JSON shows.
    word(&serde_json::to_string(&block).ok()?)
}

pub(crate) fn model(model: &Model) -> Option<protocol::ModelRef> {
    let provider = match model.provider {
        Provider::Claude => "claude",
        Provider::Codex => "codex",
        Provider::Acp => "acp",
    };
    Some(protocol::ModelRef {
        provider: word(provider)?,
        id: model.id.as_deref().and_then(word),
        backend: model.backend.as_deref().and_then(word),
    })
}

fn engine_model(model: &protocol::ModelRef) -> Option<Model> {
    let provider = match model.provider.as_str() {
        "claude" => Provider::Claude,
        "codex" => Provider::Codex,
        "acp" => Provider::Acp,
        _ => return None,
    };
    Some(Model {
        provider,
        id: model.id.as_ref().map(|id| id.as_str().to_owned()),
        backend: model.backend.as_ref().map(|b| b.as_str().to_owned()),
    })
}

pub(crate) fn engine_settings(settings: &protocol::Settings) -> Option<engine::Settings> {
    Some(engine::Settings {
        model: engine_model(&settings.model)?,
        effort: settings.effort.as_ref().map(|e| e.as_str().to_owned()),
        permissions: match settings.permissions {
            protocol::Permissions::Manual => Permissions::Manual,
            protocol::Permissions::Auto => Permissions::Auto,
            protocol::Permissions::Bypass => Permissions::Bypass,
        },
    })
}

/// A space without its folder.
pub(crate) fn space(space: &engine::Space, catalog: &Catalog) -> Option<protocol::Space> {
    let color = |rgb: u32| format!("#{:06x}", rgb & 0xff_ffff);
    Some(protocol::Space {
        id: word(&space.id())?,
        name: space.name.clone(),
        symbol: space.symbol.clone(),
        colors: [color(space.colors.0), color(space.colors.1)],
        model: model(&catalog.settle(&space.model))?,
    })
}

fn state(state: thread::State) -> protocol::State {
    match state {
        thread::State::Preparing(step) => protocol::State::Preparing { step: step.into() },
        thread::State::Saving => protocol::State::Preparing {
            step: state.label().into(),
        },
        thread::State::Running | thread::State::Background => protocol::State::Running,
        thread::State::Waiting => protocol::State::Waiting,
        thread::State::Stopping => protocol::State::Stopping,
        thread::State::Error => protocol::State::Error,
        thread::State::Failed => protocol::State::Failed,
        // The turn itself says that it was abandoned.
        thread::State::CutOff | thread::State::Stopped => protocol::State::Stopped,
        thread::State::Done => protocol::State::Done,
        thread::State::Draft => protocol::State::Draft,
        thread::State::New => protocol::State::New,
    }
}

pub(crate) fn listed(listed: &Listed) -> Option<protocol::Thread> {
    if listed.local_only {
        return None;
    }
    let summary = &listed.summary;
    Some(protocol::Thread {
        id: word(&listed.id)?,
        space: word(&listed.space)?,
        title: summary.title.to_string(),
        branch: summary.branch.as_ref().map(ToString::to_string),
        state: state(summary.state),
        pinned: summary.pinned,
        settled: summary.settled,
        // Archived records are removed from the engine's active list.
        archived: false,
        unread: summary.unread,
        needs_attention: summary.needs_attention,
        active_ms: listed.active_ms,
    })
}

fn turn_state(state: &TurnState) -> protocol::TurnState {
    use session::Outcome;
    match state {
        TurnState::Queued => protocol::TurnState::Queued,
        TurnState::Running {
            interrupt_requested: false,
        } => protocol::TurnState::Running,
        TurnState::Running {
            interrupt_requested: true,
        } => protocol::TurnState::Stopping,
        TurnState::Finished(Outcome::Completed) => protocol::TurnState::Completed,
        TurnState::Finished(Outcome::Failed { errors }) => protocol::TurnState::Failed {
            errors: errors.clone(),
        },
        TurnState::Finished(Outcome::Interrupted) => protocol::TurnState::Interrupted,
        TurnState::Finished(Outcome::Abandoned) => protocol::TurnState::Abandoned,
    }
}

fn image_count(files: &[session::Picture]) -> usize {
    files.iter().filter(|p| p.document.is_none()).count()
}

fn header(
    position: usize,
    prompt: Option<&str>,
    prompt_id: Option<&str>,
    pictures: usize,
    state: &TurnState,
) -> Option<protocol::TurnHeader> {
    Some(protocol::TurnHeader {
        id: turn_id(position)?,
        prompt: prompt.map(str::to_owned),
        prompt_id: prompt_id.and_then(word),
        pictures,
        state: turn_state(state),
    })
}

/// Cuts a long output in its middle. Its start says what ran, and its end says
/// how it went.
fn middle(text: &str, most: usize) -> (String, bool) {
    if text.len() <= most {
        return (text.to_owned(), false);
    }
    const MARK: &str = "\n…\n";
    let half = (most - MARK.len()) / 2;
    let start = &text[..text.floor_char_boundary(half)];
    let end = &text[text.ceil_char_boundary(text.len() - half)..];
    (format!("{start}{MARK}{end}"), true)
}

/// Cuts a long input at its end.
fn clip(text: &mut String, most: usize) {
    if text.len() > most {
        text.truncate(text.floor_char_boundary(most - '…'.len_utf8()));
        text.push('…');
    }
}

/// The command or the files of a call, which say more than its JSON. Empty
/// while the agent is still writing the call.
fn input(call: &session::ToolCall) -> String {
    let ToolInput::Complete(input) = &call.input else {
        return String::new();
    };
    let mut text = if let Some(command) = input["command"].as_str() {
        command.to_owned()
    } else if let Some(questions) = input["questions"].as_array() {
        let mut text = format!("{} question", questions.len());
        if questions.len() != 1 {
            let _ = text.write_char('s');
        }
        text
    } else {
        let files = call.files();
        if files.is_empty() {
            input.to_string()
        } else {
            files.join("\n")
        }
    };
    clip(&mut text, TOOL_TEXT_BYTES);
    text
}

/// `over` says that the item's turn has ended, so a call without a result will
/// not get one.
fn item(item: &session::Item, over: bool) -> Option<protocol::Item> {
    let progress = match item.state {
        BlockState::Streaming => protocol::Progress::Streaming,
        BlockState::Completed => protocol::Progress::Done,
        BlockState::Aborted => protocol::Progress::Aborted,
    };
    let content = match &item.content {
        ItemContent::Text(text) => protocol::Content::Text {
            text: text.clone(),
            state: progress,
        },
        ItemContent::Thinking(text) => protocol::Content::Thinking {
            text: text.clone(),
            state: progress,
        },
        ItemContent::ToolCall(call) => {
            let state = match &call.result {
                Some(result) => {
                    let (output, shortened) = middle(&result.output, TOOL_TEXT_BYTES);
                    match result.is_error {
                        true => protocol::ToolState::Failed { output, shortened },
                        false => protocol::ToolState::Done { output, shortened },
                    }
                }
                None if over || item.state == BlockState::Aborted => protocol::ToolState::Aborted,
                None => protocol::ToolState::Running,
            };
            protocol::Content::Tool {
                name: call.name.clone(),
                input: input(call),
                state,
            }
        }
    };
    Some(protocol::Item {
        id: item_id(item.block)?,
        content,
    })
}

pub(crate) fn turn(
    position: usize,
    prompt_id: Option<&str>,
    turn: &session::Turn,
) -> Option<protocol::Turn> {
    let over = matches!(turn.state, TurnState::Finished(_));
    Some(protocol::Turn {
        header: header(
            position,
            turn.prompt.as_deref(),
            prompt_id,
            image_count(&turn.pictures),
            &turn.state,
        )?,
        items: turn.items.iter().filter_map(|i| item(i, over)).collect(),
    })
}

/// The bytes of JSON that this takes.
pub(crate) fn size(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).map_or(0, |json| json.len())
}

/// Shortens the older tool calls of a turn that is over a page on its own, as a
/// long run of an agent is. The latest calls keep what they had.
fn fit(turn: &mut protocol::Turn) {
    let mut bytes = 0;
    for item in turn.items.iter_mut().rev() {
        bytes += size(item);
        if bytes <= SNAPSHOT_BYTES {
            continue;
        }
        let protocol::Content::Tool { input, state, .. } = &mut item.content else {
            continue;
        };
        clip(input, OLDER_TOOL_TEXT_BYTES);
        if let protocol::ToolState::Done { output, shortened }
        | protocol::ToolState::Failed { output, shortened } = state
        {
            let (cut, was_cut) = middle(output, OLDER_TOOL_TEXT_BYTES);
            *output = cut;
            *shortened |= was_cut;
        }
    }
}

/// The turns of one page, oldest first, from turns given newest first. It ends
/// at `most` turns or at [`SNAPSHOT_BYTES`], but always has the newest one.
pub(crate) fn page(
    newest_first: impl Iterator<Item = protocol::Turn>,
    most: usize,
) -> Vec<protocol::Turn> {
    let mut bytes = 0;
    let mut page: Vec<protocol::Turn> = newest_first
        .take(most)
        .enumerate()
        .map(|(number, mut turn)| {
            if number == 0 {
                fit(&mut turn);
            }
            (number, turn)
        })
        .take_while(|(number, turn)| {
            bytes += size(turn);
            *number == 0 || bytes <= SNAPSHOT_BYTES
        })
        .map(|(_, turn)| turn)
        .collect();
    page.reverse();
    page
}

pub(crate) fn changes(changes: &[Change]) -> Vec<protocol::Change> {
    let over: HashSet<usize> = changes
        .iter()
        .filter_map(|change| match change {
            Change::Turn { turn, header } if matches!(header.state, TurnState::Finished(_)) => {
                Some(*turn)
            }
            _ => None,
        })
        .collect();
    changes
        .iter()
        .filter_map(|change| match change {
            Change::Turn { turn, header: new } => Some(protocol::Change::PutTurn {
                turn: header(
                    *turn,
                    new.prompt.as_deref(),
                    new.prompt_id.as_deref(),
                    new.pictures,
                    &new.state,
                )?,
            }),
            Change::Item { turn, item: new } => Some(protocol::Change::PutItem {
                turn: turn_id(*turn)?,
                item: item(new, over.contains(turn))?,
            }),
            Change::Append { turn, block, text } => Some(protocol::Change::Append {
                turn: turn_id(*turn)?,
                item: item_id(*block)?,
                text: text.clone(),
            }),
        })
        .collect()
}

/// A request with its exact input, so that the user sees what they allow.
fn request(
    request: &session::Request,
    deny_text: protocol::DenyText,
    provider: Provider,
) -> Option<protocol::OpenRequest> {
    let ask = match &request.ask {
        Ask::Permission {
            tool,
            input,
            description,
            // A phone can't give one, so it isn't offered any.
            grants: _,
            why: _,
        } => protocol::Ask::Permission {
            tool: tool.clone(),
            input: input.clone(),
            description: description.clone(),
        },
        Ask::Question { questions, .. } => protocol::Ask::Question {
            questions: questions
                .iter()
                .map(|question| protocol::Question {
                    text: question.text.clone(),
                    header: question.header.clone(),
                    options: question
                        .options
                        .iter()
                        .map(|option| protocol::Choice {
                            label: option.label.clone(),
                            description: option.description.clone(),
                        })
                        .collect(),
                    multi_select: question.multi_select,
                    // Claude's v1 form accepts only the options it showed.
                    allow_custom_answer: provider != Provider::Claude
                        && question.allow_custom_answer,
                })
                .collect(),
        },
    };
    Some(protocol::OpenRequest {
        id: word(request.id.as_str())?,
        deny_text,
        ask,
    })
}

fn permissions(permissions: Permissions) -> protocol::Permissions {
    match permissions {
        // Keep the three values a phone can send back. Status carries the label.
        Permissions::Plan | Permissions::Manual | Permissions::Edits => {
            protocol::Permissions::Manual
        }
        Permissions::Auto => protocol::Permissions::Auto,
        Permissions::Bypass => protocol::Permissions::Bypass,
    }
}

fn desktop_mode(permissions: Permissions) -> Option<protocol::DesktopMode> {
    match permissions {
        Permissions::Plan => Some(protocol::DesktopMode::Plan),
        Permissions::Edits => Some(protocol::DesktopMode::Edits),
        Permissions::Manual | Permissions::Auto | Permissions::Bypass => None,
    }
}

pub(crate) fn status(status: &engine::Status) -> Option<protocol::Status> {
    let deny_text = match status.decline_carries_reply {
        true => protocol::DenyText::Sent,
        false => protocol::DenyText::Queued,
    };
    Some(protocol::Status {
        state: state(status.state),
        error: status.error.clone(),
        queue: protocol::Queue {
            paused: status.paused,
            prompts: status
                .queue
                .iter()
                .map(|next| protocol::Queued {
                    id: next.change.as_deref().and_then(word),
                    entry: word(&next.name),
                    text: next.message.text.clone(),
                    pictures: image_count(&next.message.pictures),
                })
                .collect(),
        },
        requests: status
            .request
            .iter()
            .filter_map(|open| request(open, deny_text, status.active_provider))
            .collect(),
        settings: protocol::Settings {
            model: model(&status.model)?,
            effort: status.effort.as_deref().and_then(word),
            permissions: permissions(status.permissions),
        },
        running_permissions: status.running_permissions.map(permissions),
        desktop_mode: desktop_mode(status.permissions),
        running_desktop_mode: status.running_permissions.and_then(desktop_mode),
        allowed_for_session: status.allowed_for_session,
        unread: status.unread,
        lost_session: status.lost.and_then(turn_id),
    })
}

pub(crate) fn models(catalog: &Catalog) -> Vec<protocol::ModelGroup> {
    catalog
        .groups()
        .iter()
        .map(|group| protocol::ModelGroup {
            name: group.name.clone(),
            listing: match group.state {
                models::State::Loading => protocol::Listing::Loading,
                models::State::Ready => protocol::Listing::Ready,
                models::State::Failed(reason) => protocol::Listing::Failed {
                    reason: reason.into(),
                },
            },
            models: group
                .entries
                .iter()
                .filter_map(|entry| {
                    Some(protocol::ModelEntry {
                        model: model(&group.model(&entry.id))?,
                        name: entry.name.clone(),
                        efforts: entry.efforts.iter().filter_map(|e| word(e)).collect(),
                        effort_if_unset: entry.level.as_deref().and_then(word),
                        older: entry.older,
                    })
                })
                .collect(),
        })
        .collect()
}

/// The reply to a change.
pub(crate) fn verdict(verdict: Verdict) -> Body {
    let failed = |code: ErrorCode| Body::Error(code.into());
    let said = |code, message: String| Body::Error(protocol::Error { code, message });
    match verdict {
        Ok(Accepted::Done) => Body::Result(Response::Done),
        Ok(Accepted::Started) => Body::Result(Response::Started),
        Ok(Accepted::Queued) => Body::Result(Response::Queued),
        Ok(Accepted::ThreadStarted(thread)) => match word(&thread) {
            Some(thread) => Body::Result(Response::ThreadStarted { thread }),
            None => failed(ErrorCode::OutcomeUnknown),
        },
        Err(rejection) => match rejection {
            Rejection::NotFound => failed(ErrorCode::NotFound),
            Rejection::SettingsChanged => failed(ErrorCode::SettingsChanged),
            Rejection::RequestClosed => failed(ErrorCode::RequestClosed),
            Rejection::TurnEnded => failed(ErrorCode::TurnEnded),
            Rejection::ProviderMissing => failed(ErrorCode::ProviderMissing),
            Rejection::CouldNotSave => failed(ErrorCode::CouldNotSave),
            Rejection::Busy => failed(ErrorCode::Busy),
            Rejection::OutcomeUnknown => failed(ErrorCode::OutcomeUnknown),
            Rejection::Invalid(why) => said(ErrorCode::InvalidMessage, why.into()),
            Rejection::Failed(why) => said(ErrorCode::Failed, why),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_output_keeps_its_start_and_its_end() {
        assert_eq!(middle("short", TOOL_TEXT_BYTES), ("short".into(), false));
        let long = format!("first line\n{}\nlast line", "é".repeat(TOOL_TEXT_BYTES));
        let (cut, shortened) = middle(&long, TOOL_TEXT_BYTES);
        assert!(shortened);
        assert!(cut.len() <= TOOL_TEXT_BYTES);
        assert!(cut.starts_with("first line\n"));
        assert!(cut.ends_with("\nlast line"));
        assert!(cut.contains("\n…\n"));
    }
    #[test]
    fn a_phone_hears_how_many_pictures_a_prompt_has_and_nothing_else_of_them() {
        let picture = |file: &str| session::Picture {
            document: None,
            file: file.into(),
            width: 1,
            height: 1,
        };
        let document = session::Picture::document(
            "75e317b4-4855-413a-b5ed-edc5700361bb",
            "private.csv".into(),
            42,
        )
        .unwrap();
        let mut session = session::Session::new();
        for event in [
            session::Event::Attached {
                pictures: vec![picture("a.png"), document, picture("b.png")],
            },
            session::Event::Sent(session::Command::Prompt("Compare".into())),
            session::Event::Sent(session::Command::Prompt("Go on".into())),
        ] {
            session.apply(event);
        }
        let turns = session.turns().iter().enumerate();
        let sent = turns.map(|(i, new)| turn(i, None, new).unwrap());
        let sent = serde_json::to_string(&sent.collect::<Vec<_>>()).unwrap();
        assert_eq!(sent.matches(r#""pictures":2"#).count(), 1);
        assert_eq!(sent.matches("pictures").count(), 1);
        assert!(!sent.contains(".png"));
        assert!(!sent.contains(".csv"));
    }
}
