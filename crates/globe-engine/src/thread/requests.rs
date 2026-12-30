//! Answering what the agent asks. An answer acts only on the request it names,
//! and only while that one is open and shown.
use super::{Refusal, Thread};
use crate::{accounts::Provider, models::Catalog};
use globe_core::{
    claude,
    session::{Ask, Command, Decision, Question, RequestId},
};
use serde::{Deserialize, Serialize};

const DECLINED: &str = "The user declined this request and said:\n";
const ANOTHER_PLAN: &str = "The user wants you to change the plan and said:\n";

/// Claude Code gives this to the model as the tool's result, so it says whose
/// words these are.
pub(crate) fn denial(reply: &str, plan: bool) -> String {
    match (reply.trim(), plan) {
        ("", false) => "Declined by the user.".into(),
        ("", true) => {
            "The user wants you to keep planning. Ask them what to change in the plan.".into()
        }
        (reply, false) => format!("{DECLINED}{reply}"),
        (reply, true) => format!("{ANOTHER_PLAN}{reply}"),
    }
}

/// What the user said when they declined, from the result that the model got.
pub fn said_against(result: &str) -> Option<&str> {
    let said = [DECLINED, ANOTHER_PLAN];
    said.iter().find_map(|start| result.strip_prefix(start))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Reply {
    /// Lets a tool run, or sends the selected labels or written answer for each question.
    Allow { choices: Vec<Vec<String>> },
    /// `reason` is what the user wrote in place of allowing.
    Deny { reason: Option<String> },
}

impl Thread {
    /// The request on screen, which is the only one an answer can act on.
    pub fn request_id(&self) -> Option<RequestId> {
        self.record.session.requests().first().map(|r| r.id.clone())
    }

    /// Codex's decline has no field for a reason.
    pub fn decline_carries_reply(&self) -> bool {
        match self.active_provider() {
            Provider::Claude => true,
            Provider::Codex => false,
        }
    }

    /// Whether an answer to this request can go out now.
    pub(super) fn answerable(&self, id: &RequestId) -> Result<(), Refusal> {
        if self.stopping {
            return Err(Refusal::Stopping);
        }
        if self.pending.is_some() {
            return Err(Refusal::Answering);
        }
        if self.request_id().as_ref() != Some(id) {
            return Err(Refusal::NotOpen);
        }
        Ok(())
    }

    /// A reason that the decline can't carry goes into the queue instead.
    pub fn answer(
        &mut self,
        catalog: &Catalog,
        id: &RequestId,
        reply: Reply,
    ) -> Result<(), Refusal> {
        self.answerable(id)?;
        let decision = match reply {
            Reply::Deny { reason } => {
                let request = self.record.session.request(id);
                let plan = request.is_some_and(|request| request.ask.plan().is_some());
                let mut message = denial("", plan);
                if let Some(reason) = reason.filter(|reason| !reason.trim().is_empty()) {
                    if self.decline_carries_reply() {
                        message = denial(&reason, plan);
                    } else {
                        self.enqueue(catalog, reason)?;
                    }
                }
                Decision::Deny { message }
            }
            Reply::Allow { choices } => {
                let Some(request) = self.record.session.request(id) else {
                    return Err(Refusal::NotOpen);
                };
                match &request.ask {
                    Ask::Permission { input, .. } => Decision::Allow {
                        input: input.clone(),
                    },
                    Ask::Question { questions, input } => {
                        if questions.is_empty() || choices.len() != questions.len() {
                            return Err(Refusal::Unanswered);
                        }
                        let labels = questions
                            .iter()
                            .zip(&choices)
                            .map(|(question, answers)| label(question, answers))
                            .collect::<Option<Vec<_>>>()
                            .ok_or(Refusal::Unanswered)?;
                        let chosen = questions
                            .iter()
                            .zip(&labels)
                            .map(|(q, label)| (q.text.as_str(), label.as_str()))
                            .collect::<Vec<_>>();
                        claude::answer_questions(input, &chosen)
                    }
                }
            }
        };
        self.send(Command::Answer {
            request: id.clone(),
            decision,
        })
    }
}

fn label(question: &Question, answers: &[String]) -> Option<String> {
    if question.allow_custom_answer {
        let [text] = answers else { return None };
        return (!text.trim().is_empty() && !text.contains('\0')).then(|| text.clone());
    }
    if answers.is_empty()
        || (!question.multi_select && answers.len() != 1)
        || answers.len() > question.options.len()
    {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    answers
        .iter()
        .all(|answer| seen.insert(answer) && question.options.iter().any(|o| o.label == *answer))
        .then(|| answers.join(", "))
}
