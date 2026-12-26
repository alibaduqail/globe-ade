//! What the user writes: words, and the pictures that go with them.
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

/// "1 picture" or "3 pictures", for where they can't be shown.
pub fn counted(pictures: usize) -> String {
    match pictures {
        1 => "1 picture".into(),
        n => format!("{n} pictures"),
    }
}

/// A prompt from another computer, whose pictures stay there.
pub(crate) fn with_pictures(prompt: Option<String>, pictures: usize) -> Option<String> {
    match (prompt, pictures) {
        (prompt, 0) => prompt,
        (Some(text), n) if !text.trim().is_empty() => Some(format!("{text}\n\n({})", counted(n))),
        (_, n) => Some(format!("({})", counted(n))),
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
