//! Text and attachments in a user message.
use globe_core::session::Picture;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
}

impl<T: Into<String>> From<T> for Message {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            pictures: Vec::new(),
        }
    }
}

impl Message {
    /// Nothing in it that an agent could go by.
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty() && self.pictures.is_empty()
    }

    /// Globe stores long pastes in the original thread. A sibling can't read them.
    pub fn comparison_text(&self) -> bool {
        let pasted = self.text.split("/pasted/pasted-").skip(1).any(|tail| {
            tail.split_once(".txt").is_some_and(|(number, _)| {
                !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit())
            })
        });
        !self.is_blank()
            && !self.text.trim_start().starts_with(['/', '／'])
            && self.pictures.is_empty()
            && !pasted
    }

    /// What the draft is while this prompt is on its way: the prompt, then what
    /// was written since. A crash or a failure before the agent has it loses neither.
    pub fn then(mut self, since: Self) -> Self {
        if self.text.is_empty() {
            self.text = since.text;
        } else if !since.text.is_empty() {
            self.text.push_str("\n\n");
            self.text.push_str(&since.text);
        }
        self.pictures.extend(since.pictures);
        self
    }

    /// What was written since, once the agent has this prompt. The reverse of
    /// [`Self::then`].
    pub(crate) fn since(&self, draft: &Self) -> Option<Self> {
        let rest = draft.text.strip_prefix(&self.text)?;
        let text = match rest.is_empty() || self.text.is_empty() {
            true => rest,
            false => rest.strip_prefix("\n\n")?,
        };
        Some(Self {
            text: text.to_owned(),
            pictures: draft.pictures.strip_prefix(&*self.pictures)?.to_vec(),
        })
    }
}

pub fn attachment_count<'a>(files: impl IntoIterator<Item = &'a Picture>) -> String {
    let mut count = 0;
    let mut documents = 0;
    for file in files {
        count += 1;
        documents += usize::from(file.document.is_some());
    }
    match (count, documents) {
        (_, 0) => counted(count),
        (1, _) => "1 file".into(),
        (n, d) if n == d => format!("{n} files"),
        _ => format!("{count} attachments"),
    }
}

/// "1 picture" or "3 pictures", for where they can't be shown.
pub fn counted(pictures: usize) -> String {
    match pictures {
        1 => "1 picture".into(),
        n => format!("{n} pictures"),
    }
}

/// The part that names a thread and its branch, up to the first empty line. What
/// is typed behind a prompt on its way changes neither.
pub(crate) fn opening(text: &str) -> &str {
    let text = text.trim_start();
    text.split_once("\n\n").map_or(text, |(opening, _)| opening)
}

#[cfg(test)]
mod tests {
    use super::{Message, Picture};

    fn message(text: &str, pictures: &[&str]) -> Message {
        let picture = |file: &&str| Picture {
            document: None,
            file: (*file).into(),
            width: 1,
            height: 1,
        };
        Message {
            text: text.into(),
            pictures: pictures.iter().map(picture).collect(),
        }
    }

    #[test]
    fn only_ordinary_text_can_be_sent_to_both_comparison_copies() {
        assert!(message("Read src/main.rs", &[]).comparison_text());
        for text in [
            " ",
            " /goal finish",
            "／compact",
            "Read @\"/a b/pasted/pasted-13.txt\"",
        ] {
            assert!(!message(text, &[]).comparison_text());
        }
        assert!(!message("Look", &["photo.png"]).comparison_text());
    }

    #[test]
    fn what_was_written_behind_a_prompt_is_found_again() {
        let since = [
            message("", &[]),
            message("more", &[]),
            message("", &["b"]),
            message("more", &["b"]),
        ];
        for prompt in [
            message("Go", &["a"]),
            message("", &["a"]),
            message("Go", &[]),
        ] {
            for since in &since {
                let draft = prompt.clone().then(since.clone());
                assert_eq!(prompt.since(&draft).as_ref(), Some(since), "{prompt:?}");
            }
        }
        // The same words with another picture are another message.
        assert_eq!(message("Go", &["a"]).since(&message("Go", &["b"])), None);
        assert_eq!(message("Go", &[]).since(&message("Got it", &[])), None);
    }
}
