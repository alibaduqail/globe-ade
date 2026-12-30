//! A question has the same public identity and choices in the desktop host and its tools.
use super::Thread;
use globe_core::session::{Question, RequestId, TurnState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Launch receipts keep the original ID even after a rewind. For the current
/// transcript use Record::run_id.
pub fn run(thread: &str, turn: usize) -> String {
    run_at(thread, turn, None)
}

pub fn run_at(thread: &str, turn: usize, revision: Option<u64>) -> String {
    match revision {
        Some(revision) => format!("orbit:{thread}:run:{turn}.{revision}"),
        None => format!("orbit:{thread}:run:{turn}"),
    }
}

pub fn request(thread: &str, id: &RequestId) -> String {
    Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("orbit:{thread}:request:{}", id.as_str()).as_bytes(),
    )
    .to_string()
}

pub fn question(run: &str, id: &RequestId, opened_at: u64) -> String {
    request(&format!("{run}:question:{opened_at}"), id)
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum Choice {
    Single(String),
    Multiple(Vec<String>),
}

pub fn running(thread: &Thread) -> Option<usize> {
    let turns = thread.record().session.turns();
    let (last, earlier) = turns.split_last()?;
    if matches!(last.state, TurnState::Finished(_))
        || earlier
            .last()
            .is_some_and(|turn| !matches!(turn.state, TurnState::Finished(_)))
    {
        return None;
    }
    Some(earlier.len())
}

pub fn supported(questions: &[Question]) -> bool {
    let mut texts = HashSet::new();
    !questions.is_empty()
        && questions.iter().all(|question| {
            let mut labels = HashSet::new();
            !question.text.trim().is_empty()
                && texts.insert(question.text.trim())
                && (!question.options.is_empty() || question.allow_custom_answer)
                && question.options.iter().all(|option| {
                    !option.label.trim().is_empty() && labels.insert(option.label.trim())
                })
        })
}

pub fn selected(
    questions: &[Question],
    answers: &HashMap<String, Choice>,
) -> Option<Vec<Vec<String>>> {
    if questions.len() != answers.len() {
        return None;
    }
    questions
        .iter()
        .enumerate()
        .map(
            |(index, question)| match (question.multi_select, answers.get(&index.to_string())?) {
                (multi, Choice::Single(label))
                    if !label.contains('\0')
                        && (question.allow_custom_answer
                            || (!multi && question.options.iter().any(|o| &o.label == label))) =>
                {
                    Some(vec![label.clone()])
                }
                (true, Choice::Multiple(labels))
                    if !labels.is_empty()
                        && labels
                            .iter()
                            .all(|l| question.options.iter().any(|o| &o.label == l))
                        && labels.iter().collect::<HashSet<_>>().len() == labels.len() =>
                {
                    Some(labels.clone())
                }
                _ => None,
            },
        )
        .collect()
}

pub fn describe((index, question): (usize, &Question)) -> Value {
    let header = question
        .header
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let choices = question
        .options
        .iter()
        .map(|choice| {
            let label = choice.label.trim();
            let description = choice
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            json!({"label":label, "value":choice.label, "description":description.unwrap_or(label)})
        })
        .collect::<Vec<_>>();
    json!({
        "id":index.to_string(), "header":header.unwrap_or("Question"),
        "question":question.text.trim(), "options":choices,"multiSelect":question.multi_select,
        "required":true,"allowCustomAnswer":question.allow_custom_answer
    })
}
