//! The detail projection and the responder consult the same live request.
//! The provider's request ID is scoped to its turn, even when a CLI reuses it.
use crate::ids;
use globe_core::session::{Ask, Request};
pub(super) use globe_engine::thread::questions::Choice;
pub(crate) use globe_engine::thread::questions::running;
use globe_engine::thread::questions::{selected, supported};
use globe_engine::{
    engine::{Answer, Rejection, SupervisedAction},
    models::Catalog,
    thread::{AnswerBatch, AnswerTarget, State, Thread},
};
use std::collections::HashMap;

pub(crate) fn actionable(thread: &Thread) -> Option<&Request> {
    direct_request(thread, None)
}

pub(crate) fn direct_request<'a>(
    thread: &'a Thread,
    catalog: Option<&Catalog>,
) -> Option<&'a Request> {
    let built_in = thread.supervised();
    if !thread.open()
        || thread.state() != State::Waiting
        || thread.agent().is_none()
        || (!built_in && !catalog.is_some_and(|c| thread.direct_supervised(c)))
    {
        return None;
    }
    running(thread)?;
    let request = thread.record().session.requests().first()?;
    let supported = match &request.ask {
        Ask::Permission { tool, grants, .. } => {
            !tool.trim().is_empty()
                && (built_in || grants.is_empty())
                && request.ask.plan().is_none()
                && !matches!(
                    tool.as_str(),
                    "extra permissions for this turn" | "AskUserQuestion"
                )
        }
        Ask::Question { questions, .. } => built_in && supported(questions),
    };
    supported.then_some(request)
}

pub(crate) fn can_accept(ask: &Ask) -> bool {
    matches!(ask, Ask::Permission { description: Some(description), .. } if !description.trim().is_empty())
}

pub(crate) fn answer_target(thread: &Thread, id: &str, indices: &[usize]) -> Option<AnswerTarget> {
    let request = actionable(thread)?;
    let Ask::Question { questions, .. } = &request.ask else {
        return None;
    };
    if ids::live_request(&thread.record().run_id(running(thread)?), request) != id
        || indices
            .iter()
            .any(|i| !questions.get(*i).is_some_and(|q| q.allow_custom_answer))
    {
        return None;
    }
    thread.answer_target()
}

pub(super) fn answer(
    thread: &Thread,
    catalog: &Catalog,
    id: &str,
    decision: Option<&str>,
    feedback: Option<&str>,
    answers: Option<&HashMap<String, Choice>>,
    files: Option<AnswerBatch>,
) -> Result<SupervisedAction<'static>, Rejection> {
    let request = direct_request(thread, Some(catalog)).ok_or(Rejection::RequestClosed)?;
    let turn = running(thread).ok_or(Rejection::TurnEnded)?;
    if ids::live_request(&thread.record().run_id(turn), request) != id {
        return Err(Rejection::RequestClosed);
    }
    let invalid = Rejection::Invalid("That answer doesn't fit the request.");
    let answer = match (&request.ask, decision, answers) {
        (ask, Some("accept"), None) if files.is_none() && can_accept(ask) => Answer::Allow,
        (Ask::Permission { .. }, Some("decline"), None) if files.is_none() => {
            // A direct review must never enqueue a follow-up when the provider
            // cannot carry the explanation in its denial.
            if feedback.is_some() && !thread.decline_carries_reply() {
                return Err(invalid);
            }
            Answer::Deny {
                message: feedback.map(str::to_owned),
            }
        }
        (Ask::Question { questions, .. }, None, Some(answers)) => Answer::Question {
            choices: selected(questions, answers).ok_or(invalid)?,
            files,
        },
        _ => return Err(invalid),
    };
    Ok(SupervisedAction::Answer(request.id.clone(), answer))
}
