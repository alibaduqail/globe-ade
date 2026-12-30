//! Interactive questions, matching packages/client-runtime/src/state/pendingUserInput.ts.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Questions {
    pub request_id: String,
    pub questions: Vec<Question>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<Choice>,
    #[serde(default)]
    pub multi_select: bool,
    pub min_selections: Option<usize>,
    pub allow_custom_answer: Option<bool>,
    pub initial_answer: Option<String>,
    pub required: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Choice {
    pub label: String,
    pub description: String,
    pub value: Option<String>,
    pub preview: Option<String>,
}

impl Choice {
    pub fn value(&self) -> &str {
        self.value.as_deref().unwrap_or_else(|| self.label.trim())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DraftAnswer {
    pub selected: Vec<String>,
    pub text: Option<String>,
}

#[derive(Clone, Debug, Serialize, Eq, PartialEq)]
#[serde(untagged)]
pub enum Answer {
    Single(String),
    Multiple(Vec<String>),
}

impl Question {
    pub fn custom(&self) -> bool {
        self.allow_custom_answer != Some(false)
            && !(self.multi_select && self.required == Some(true) && self.min_selections.is_some())
    }

    fn answer(&self, draft: &DraftAnswer, attached: bool) -> Option<Answer> {
        let text = draft.text.as_deref().filter(|_| self.custom()).map(|s| {
            if self.initial_answer.is_some() {
                s
            } else {
                s.trim()
            }
        });
        if let Some(text) = text.filter(|s| !s.is_empty()) {
            return Some(Answer::Single(text.to_string()));
        }
        if self.required == Some(false) && self.options.is_empty() {
            return Some(Answer::Single(String::new()));
        }
        let mut selected = Vec::new();
        for value in &draft.selected {
            let Some(choice) = self.options.iter().find(|o| o.value() == value) else {
                continue;
            };
            let value = choice.value().to_owned();
            if !selected.contains(&value) {
                selected.push(value);
            }
        }
        if self.multi_select {
            if selected.is_empty() {
                if let Some(value) = text.filter(|_| self.initial_answer.is_some()) {
                    return Some(Answer::Single(value.to_owned()));
                }
                if attached {
                    return Some(Answer::Single(String::new()));
                }
                return (self.required != Some(true)).then_some(Answer::Multiple(vec![]));
            }
            return (selected.len() >= self.min_selections.unwrap_or(1))
                .then_some(Answer::Multiple(selected));
        }
        selected
            .into_iter()
            .next()
            .or_else(|| {
                text.filter(|_| self.initial_answer.is_some())
                    .map(str::to_owned)
            })
            .or_else(|| attached.then(String::new))
            .map(Answer::Single)
    }
}

impl Questions {
    /// An absent optional single choice contributes no key. A provider may
    /// distinguish that from explicitly answering an empty multi-select.
    pub fn answers(
        &self,
        drafts: &BTreeMap<String, DraftAnswer>,
    ) -> Option<BTreeMap<String, Answer>> {
        self.answers_with_files(drafts, &[])
    }

    pub fn answers_with_files(
        &self,
        drafts: &BTreeMap<String, DraftAnswer>,
        attached: &[usize],
    ) -> Option<BTreeMap<String, Answer>> {
        if self.questions.is_empty()
            || attached
                .iter()
                .any(|i| !self.questions.get(*i).is_some_and(Question::custom))
        {
            return None;
        }
        let empty = DraftAnswer::default();
        let mut submitted = BTreeMap::new();
        let mut seen = std::collections::HashSet::new();
        for (i, question) in self.questions.iter().enumerate() {
            if !seen.insert(&question.id) {
                return None;
            }
            let draft = drafts.get(&question.id).unwrap_or(&empty);
            match question.answer(draft, attached.contains(&i)) {
                Some(answer) => {
                    submitted.insert(question.id.clone(), answer);
                }
                None if question.required == Some(false) => {}
                None => return None,
            }
        }
        Some(submitted)
    }
}

#[cfg(test)]
mod tests {
    use super::{DraftAnswer, Questions};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn files_answer_only_their_own_custom_questions() {
        let form: Questions = serde_json::from_value(json!({
            "requestId":"r","questions":[
                {"id":"note","header":"Notes","question":"Why?","options":[],"required":true},
                {"id":"fixed","header":"Destination","question":"Where?","allowCustomAnswer":false,
                 "options":[{"label":"Home","description":""}]},
                {"id":"details","header":"More","question":"What?","options":[],"required":false}
            ]
        }))
        .unwrap();
        let drafts = BTreeMap::from([(
            "fixed".into(),
            DraftAnswer {
                selected: vec!["Home".into()],
                ..Default::default()
            },
        )]);
        assert!(form.answers_with_files(&drafts, &[2]).is_none());
        assert!(form.answers_with_files(&drafts, &[0, 1]).is_none());
        assert!(form.answers_with_files(&drafts, &[0, 3]).is_none());
        assert_eq!(
            serde_json::to_value(form.answers_with_files(&drafts, &[0, 0])).unwrap(),
            json!({"note":"","fixed":"Home","details":""})
        );
    }

    #[test]
    fn submitted_answers_keep_provider_values_and_require_distinct_selections() {
        let set:Questions=serde_json::from_value(json!({
            "requestId":"pending","questions":[
                {"id":"one","header":"Language","question":"Which?","options":[
                {"label":"Rust","description":"","value":" native "},{"label":"Other","description":""}],"allowCustomAnswer":false},
                {"id":"checks","header":"Checks","question":"Which?","multiSelect":true,"minSelections":2,"required":true,
                "options":[{"label":"Test","description":""},{"label":"Build","description":""}]},
                {"id":"maybe","header":"Optional","question":"Pick one","required":false,"options":[{"label":"Two","description":""}]}
            ]
        })).unwrap();
        let mut drafts = BTreeMap::from([
            (
                "one".into(),
                DraftAnswer {
                    selected: vec![" native ".into()],
                    text: Some("not allowed".into()),
                },
            ),
            (
                "checks".into(),
                DraftAnswer {
                    selected: vec!["Test".into(), "Test".into(), "unknown".into()],
                    text: Some("bypass".into()),
                },
            ),
        ]);
        assert_eq!(set.answers(&drafts), None);
        drafts
            .get_mut("checks")
            .unwrap()
            .selected
            .push("Build".into());
        assert_eq!(
            serde_json::to_value(set.answers(&drafts)).unwrap(),
            json!({"one":" native ","checks":["Test","Build"]})
        );
    }

    #[test]
    fn a_custom_answer_is_trimmed_unless_the_input_began_with_text() {
        let q: Questions = serde_json::from_value(json!({
            "requestId":"r","questions":[
                {"id":"a","header":"First","question":"Which?","options":[]},
                {"id":"b","header":"Edit","question":"How?","initialAnswer":"old","options":[]}
            ]
        }))
        .unwrap();
        let answer = DraftAnswer {
            text: Some("  new  ".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(q.answers(&BTreeMap::from([
                ("a".into(), answer.clone()),
                ("b".into(), answer)
            ])))
            .unwrap(),
            json!({"a":"new","b":"  new  "})
        );
    }
}
