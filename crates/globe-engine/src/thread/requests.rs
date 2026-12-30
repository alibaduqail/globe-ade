//! Answering what the agent asks. An answer acts only on the request it names,
//! and only while that one is open and shown.
use super::{Refusal, Thread, queue::PromptSource};
use crate::{accounts::Provider, models::Catalog};
use globe_core::{
    claude,
    runtime::acp_form::Form,
    session::{Ask, Command, Decision, Question, RequestId},
};
use serde::{Deserialize, Serialize};

mod attachments;
pub(super) use attachments::PendingAnswer;
pub use attachments::{AnswerBatch, AnswerTarget, StagedAnswer};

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
    /// Allows a tool, or sends the selected labels or written answer for each question.
    Allow { choices: Vec<Vec<String>> },
    WithFiles {
        choices: Vec<Vec<String>>,
        batch: AnswerBatch,
    },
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
            Provider::Codex | Provider::Acp => false,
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

    /// A client's decline can queue its explanation without taking text from
    /// the desktop composer. Desktop answers arrive through Action::Answer.
    pub fn answer(
        &mut self,
        catalog: &Catalog,
        id: &RequestId,
        reply: Reply,
    ) -> Result<(), Refusal> {
        self.answer_from(catalog, id, reply, PromptSource::Client)
    }

    pub(super) fn answer_from(
        &mut self,
        catalog: &Catalog,
        id: &RequestId,
        reply: Reply,
        source: PromptSource,
    ) -> Result<(), Refusal> {
        self.answerable(id)?;
        let mut pending = None;
        let decision = match reply {
            Reply::WithFiles { choices, batch } => {
                let target = self.answer_target().ok_or(Refusal::NotOpen)?;
                let (choices, saved) = target.claim(self, id, &choices, batch)?;
                pending = Some(saved);
                self.allow_once(id, &choices)?
            }
            Reply::Deny { reason } => {
                let request = self.record.session.request(id);
                let plan = request.is_some_and(|request| request.ask.plan().is_some());
                let mut message = denial("", plan);
                if let Some(reason) = reason.filter(|reason| !reason.trim().is_empty()) {
                    if !self.decline_carries_reply() {
                        let answer = Command::Answer {
                            request: id.clone(),
                            decision: Decision::Deny { message },
                        };
                        return self.decline_and_queue(catalog, answer, reason, source);
                    }
                    message = denial(&reason, plan);
                }
                Decision::Deny { message }
            }
            Reply::Allow { choices } => self.allow_once(id, &choices)?,
        };
        self.send(Command::Answer {
            request: id.clone(),
            decision,
        })?;
        // Only the writer needs the absolute paths. The window mirrors pending commands.
        if pending.is_some()
            && let Some(Command::Answer {
                decision: Decision::Allow { input },
                ..
            }) = &mut self.pending
        {
            *input = serde_json::Value::Null;
        }
        self.pending_answer = pending;
        Ok(())
    }

    fn allow_once(&self, id: &RequestId, choices: &[Vec<String>]) -> Result<Decision, Refusal> {
        let request = self.record.session.request(id).ok_or(Refusal::NotOpen)?;
        match &request.ask {
            Ask::Permission { .. } if !choices.is_empty() => Err(Refusal::Unanswered),
            Ask::Permission { input, .. } => Ok(Decision::Allow {
                input: input.clone(),
            }),
            Ask::Question { input, .. } if self.active_provider() == Provider::Acp => {
                Form::from_input(input)
                    .filter(|form| form.ask() == request.ask)
                    .and_then(|form| form.decision(choices))
                    .ok_or(Refusal::Unanswered)
            }
            Ask::Question { questions, input } => {
                if choices.len() != questions.len() || !super::questions::supported(questions) {
                    return Err(Refusal::Unanswered);
                }
                let labels = questions
                    .iter()
                    .zip(choices)
                    .map(|(q, set)| label(q, set))
                    .collect::<Option<Vec<_>>>()
                    .ok_or(Refusal::Unanswered)?;
                let chosen = questions
                    .iter()
                    .zip(&labels)
                    .map(|(q, label)| (q.text.as_str(), label.as_str()))
                    .collect::<Vec<_>>();
                Ok(claude::answer_questions(input, &chosen))
            }
        }
    }
}

fn label(question: &Question, answers: &[String]) -> Option<String> {
    if answers
        .iter()
        .any(|text| text.trim().is_empty() || text.contains('\0'))
    {
        return None;
    }
    // A custom answer is one string. A Claude question can also allow
    // multiple listed choices, which must still be distinct and on the form.
    if question.allow_custom_answer
        && let [text] = answers
    {
        return Some(text.clone());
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
        .all(|answer| {
            seen.insert(answer)
                && question
                    .options
                    .iter()
                    .any(|option| &option.label == answer)
        })
        .then(|| answers.join(", "))
}

#[cfg(test)]
mod tests {
    use super::{Ask, Decision, Question, Refusal, Reply, RequestId, Thread};
    use crate::{
        history::Record,
        models::{Catalog, Model},
    };
    use globe_core::session::{Choice, Event, ToolCallId};
    use serde_json::json;

    fn question(text: &str, labels: &[&str], custom: bool, multiple: bool) -> Question {
        Question {
            text: text.into(),
            header: None,
            options: labels
                .iter()
                .map(|label| Choice {
                    label: (*label).into(),
                    description: None,
                })
                .collect(),
            allow_custom_answer: custom,
            multi_select: multiple,
        }
    }

    #[test]
    fn a_decline_rejected_by_the_writer_neither_queues_the_reason_nor_takes_the_draft() {
        use crate::{accounts::Provider, thread::Action};
        use globe_core::session::{Command, SessionId};
        let mut record = Record::new("/project".into());
        let request = RequestId::new("ask");
        for event in [
            Event::ProcessStarted,
            Event::Sent(Command::Prompt("Start".into())),
            Event::TurnStarted {
                session: SessionId::new("s"),
                model: "test".into(),
                cwd: "/project".into(),
            },
            Event::RequestOpened {
                request: request.clone(),
                call: ToolCallId::new("permission"),
                ask: Ask::Permission {
                    tool: "Edit".into(),
                    input: json!({}),
                    description: None,
                    grants: vec![],
                    why: Default::default(),
                },
            },
        ] {
            record.session.apply(event);
        }
        let mut thread = Thread::new(
            record,
            None,
            Model {
                provider: Provider::Codex,
                ..Model::default()
            },
        );
        let catalog = Catalog::loading();
        thread.keep_draft("Wait");
        assert!(thread.can_queue());
        let reply = Reply::Deny {
            reason: Some("Wait".into()),
        };
        assert_eq!(
            thread.answer(&catalog, &request, reply.clone()),
            Err(Refusal::Idle)
        );
        assert_eq!(
            thread.perform(&catalog, Action::Answer { request, reply }),
            Err(Refusal::Idle)
        );
        assert!(thread.queue().is_empty());
        assert_eq!(thread.record().draft, "Wait");
    }

    #[test]
    fn only_the_displayed_form_accepts_its_own_labels_and_written_answer() {
        let mut record = Record::new("/project".into());
        let first = RequestId::new("first");
        let second = RequestId::new("next");
        record.session.apply(Event::RequestOpened {
            request: first.clone(),
            call: ToolCallId::new("ask"),
            ask: Ask::Question {
                questions: vec![
                    question("Branch", &["main", "dev"], false, false),
                    question("Note", &[], true, false),
                    question("Checks", &["Unit", "UI"], true, true),
                ],
                input: json!({"source":"form"}),
            },
        });
        record.session.apply(Event::RequestOpened {
            request: second.clone(),
            call: ToolCallId::new("tool"),
            ask: Ask::Permission {
                tool: "Edit".into(),
                input: json!({}),
                description: None,
                grants: vec![],
                why: Default::default(),
            },
        });
        let mut thread = Thread::new(record, None, Model::default());
        let catalog = Catalog::loading();
        let choices = vec![
            vec!["main".into()],
            vec![" A note ".into()],
            vec!["UI".into(), "Unit".into()],
        ];
        let reply = Reply::Allow {
            choices: choices.clone(),
        };
        assert_eq!(
            thread.answer(&catalog, &second, reply.clone()),
            Err(Refusal::NotOpen)
        );
        for (index, invalid) in [
            (0, vec!["other"]),
            (0, vec!["main", "dev"]),
            (1, vec![" "]),
            (1, vec!["a\0b"]),
            (1, vec!["one", "two"]),
            (2, vec!["Unit", "Unit"]),
            (2, vec!["Unit", "other"]),
        ] {
            let mut wrong = choices.clone();
            wrong[index] = invalid.into_iter().map(String::from).collect();
            assert_eq!(
                thread.answer(&catalog, &first, Reply::Allow { choices: wrong }),
                Err(Refusal::Unanswered)
            );
            assert_eq!(thread.request_id().as_ref(), Some(&first));
        }
        assert_eq!(
            thread.allow_once(&first, &choices).unwrap(),
            Decision::Allow {
                input: json!({"source":"form", "answers":{
                    "Branch":"main", "Note":" A note ", "Checks":"UI, Unit"
                }}),
            }
        );
        thread.record.session.apply(Event::RequestWithdrawn {
            request: first.clone(),
        });
        assert_eq!(
            thread.answer(&catalog, &first, reply.clone()),
            Err(Refusal::NotOpen)
        );
        assert_eq!(
            thread.answer(&catalog, &second, reply),
            Err(Refusal::Unanswered)
        );
        assert_eq!(
            thread.allow_once(&second, &[]).unwrap(),
            Decision::Allow { input: json!({}) }
        );
    }
}
