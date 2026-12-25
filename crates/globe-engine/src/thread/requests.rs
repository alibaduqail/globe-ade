//! Answering what the agent asks. An answer acts only on the request it names,
//! and only while that one is open and shown.
use super::{Refusal, Thread};
use crate::{accounts::Provider, models::Catalog};
use globe_core::{
    claude,
    session::{Ask, Command, Decision, RequestId},
};
use serde::{Deserialize, Serialize};

/// Claude Code gives this to the model as the tool's result, so it says whose
/// words these are.
pub fn denial(reply: &str) -> String {
    match reply.trim() {
        "" => "Declined by the user.".into(),
        reply => format!("The user declined this request and said:\n{reply}"),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Reply {
    /// Lets a tool run, or answers a question with the options picked for each part.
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
        if let Some(far) = &self.far {
            return far.decline_carries_reply;
        }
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
                let mut message = denial("");
                if let Some(reason) = reason.filter(|reason| !reason.trim().is_empty()) {
                    if self.decline_carries_reply() {
                        message = denial(&reason);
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
                        if questions.is_empty()
                            || choices.len() != questions.len()
                            || choices.iter().any(Vec::is_empty)
                        {
                            return Err(Refusal::Unanswered);
                        }
                        let labels = choices.iter().map(|set| set.join(", ")).collect::<Vec<_>>();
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
