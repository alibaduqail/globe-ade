//! A topic belongs to the thread, independently of the desktop's split panes.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_general_category::get_general_category;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadGroup {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<GroupIcon>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum GroupIcon {
    Lucide { name: String, color: String },
    Emoji { emoji: String },
    Monogram { text: String, color: String },
}

const COLORS: &[&str] = &[
    "gray", "red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal", "cyan", "sky",
    "blue", "indigo", "violet", "purple", "fuchsia", "pink", "rose",
];

fn label(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.trim() == text
        && !text.chars().any(char::is_control)
        && text.encode_utf16().count() <= max
}

// Match the editor's counting rules in packages/shared/src/projectMonogram.ts.
// Some vowel signs and stacked consonants split a letter across graphemes.
fn monogram(text: &str) -> bool {
    if !label(text, 32) {
        return false;
    }
    let mut normalized = String::with_capacity(text.len());
    let mut base_end = 0;
    for (index, c) in text.char_indices() {
        let category = get_general_category(c).abbreviation();
        let base = category.starts_with(['L', 'N']);
        if !base
            && (index == 0 || !(category.starts_with('M') || matches!(c, '\u{200c}' | '\u{200d}')))
        {
            return false;
        }
        let before = &text[..index];
        if base && joined_consonant(before, c as u32) {
            // Remove the virama as well so it cannot bind the next letter.
            normalized.truncate(base_end);
            continue;
        }
        let sign = matches!(
            c as u32,
            0x102b | 0x102c | 0x1038 | 0x1062..=0x1064 | 0x1067..=0x106d
            | 0x1083 | 0x1087..=0x108c | 0x108f | 0x109a..=0x109c
            | 0x1a61 | 0x1a63 | 0x1a64 | 0xaa7b | 0xaa7d | 0x11720 | 0x11721
        );
        let sara_am =
            matches!(c, '\u{e32}' | '\u{eb2}') && before.ends_with(['\u{e4d}', '\u{ecd}']);
        if !sign && !sara_am {
            normalized.push(c);
            if base {
                base_end = normalized.len();
            }
        }
    }
    normalized.graphemes(true).count() <= 2
}

fn joined_consonant(before: &str, next: u32) -> bool {
    if matches!(next, 0x1a20..=0x1a54) {
        let mut stack = before.chars().rev().map(u32::from).filter(|c| {
            !matches!(c, 0x1a56 | 0x1a58..=0x1a5e | 0x1a62 | 0x1a65..=0x1a6c | 0x1a73..=0x1a7c | 0x1a7f | 0x200d)
        });
        return stack.next() == Some(0x1a60) && matches!(stack.next(), Some(0x1a20..=0x1a54));
    }
    let mut prefix = before.chars().rev().map(u32::from);
    let last = prefix.next();
    let zwj = last == Some(0x200d);
    let virama = if zwj { prefix.next() } else { last };
    let preceding = prefix.next();
    match virama {
        Some(0x094d) => matches!(next, 0x0915..=0x0939 | 0x0958..=0x095f | 0x0978..=0x097f),
        Some(0x09cd) => matches!(next, 0x0995..=0x09b9 | 0x09dc..=0x09df | 0x09f0 | 0x09f1),
        Some(0x0a4d) => matches!(next, 0x0a15..=0x0a39 | 0x0a59..=0x0a5e),
        Some(0x0acd) => matches!(next, 0x0a95..=0x0ab9 | 0x0af9),
        Some(0x0b4d) => matches!(next, 0x0b15..=0x0b39 | 0x0b5c..=0x0b5f | 0x0b71),
        Some(0x0c4d) => matches!(next, 0x0c15..=0x0c39 | 0x0c58..=0x0c5a | 0x0c5d),
        Some(0x0ccd) => matches!(next, 0x0c95..=0x0cb9 | 0x0cdd | 0x0cde),
        Some(0x0d4d) => !zwj && matches!(next, 0x0d15..=0x0d3a),
        Some(0x0dca) => (zwj || preceding == Some(0x200d)) && matches!(next, 0x0d9a..=0x0dc6),
        Some(0x1039) => !zwj && matches!(next, 0x1000..=0x1021),
        Some(0x17d2) => !zwj && matches!(next, 0x1780..=0x17a2),
        Some(0x1b44) => !zwj && matches!(next, 0x1b0b | 0x1b0c | 0x1b13..=0x1b33 | 0x1b45..=0x1b4c),
        Some(0x1bab) => matches!(next, 0x1b8a..=0x1ba0 | 0x1bae | 0x1baf | 0x1bbb..=0x1bbd),
        Some(0xa9c0) => !zwj && matches!(next, 0xa989..=0xa98b | 0xa98f..=0xa9b2),
        Some(0xaaf6) => matches!(next, 0xaae0..=0xaaea | 0xabc0..=0xabda),
        Some(0x11046) => matches!(next, 0x11013..=0x11037),
        Some(0x11133) => {
            matches!(preceding, Some(0x11100..=0x1114f))
                && matches!(next, 0x11107..=0x11126 | 0x11144 | 0x11147)
        }
        Some(0x1134d) => matches!(next, 0x11315..=0x11339),
        Some(0x11442) => {
            matches!(preceding, Some(0x11400..=0x1147f)) && matches!(next, 0x1140e..=0x11434)
        }
        Some(0x115bf) => matches!(next, 0x1158e..=0x115ae),
        Some(0x11f42) => {
            matches!(preceding, Some(0x11f00..=0x11f5f)) && matches!(next, 0x11f12..=0x11f33)
        }
        _ => false,
    }
}

impl ThreadGroup {
    pub fn from_title(title: &str) -> Self {
        let title = title
            .split(|c: char| c.is_control() || c.is_whitespace())
            .filter(|piece| !piece.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut units = 0;
        let name = title
            .graphemes(true)
            .take_while(|part| {
                units += part.encode_utf16().count();
                units <= 80
            })
            .collect::<String>();
        let name = name.trim_end();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: if name.is_empty() {
                "Thread group"
            } else {
                name
            }
            .to_owned(),
            icon: None,
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=64).contains(&self.id.len())
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return Err("Use a group ID of up to 64 letters, numbers, hyphens or underscores.");
        }
        if !label(&self.name, 80) {
            return Err("Give the group a single-line name of up to 80 characters.");
        }
        let valid = match &self.icon {
            None => true,
            Some(GroupIcon::Lucide { name, color }) => {
                name.len() <= 64
                    && name.split('-').all(|part| {
                        !part.is_empty()
                            && part
                                .bytes()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    })
                    && COLORS.contains(&color.as_str())
            }
            Some(GroupIcon::Emoji { emoji }) => label(emoji, 32),
            Some(GroupIcon::Monogram { text, color }) => {
                monogram(text) && COLORS.contains(&color.as_str())
            }
        };
        valid.then_some(()).ok_or(
            "Use a Lucide icon, an emoji or a one or two letter monogram with a supported color.",
        )
    }

    pub fn schema() -> Value {
        let color = json!({"type":"string","enum":COLORS});
        json!({"type":"object","additionalProperties":false,"required":["id","name"],
        "properties":{
            "id":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[a-zA-Z0-9_-]+$"},
            "name":{"type":"string","minLength":1,"maxLength":80},
            "icon":{"anyOf":[
                {"type":"object","additionalProperties":false,"required":["kind","name","color"],
                    "properties":{"kind":{"const":"lucide"},"name":{"type":"string","maxLength":64,"pattern":"^[a-z0-9]+(-[a-z0-9]+)*$"},"color":color}},
                {"type":"object","additionalProperties":false,"required":["kind","emoji"],
                    "properties":{"kind":{"const":"emoji"},"emoji":{"type":"string","minLength":1,"maxLength":32}}},
                {"type":"object","additionalProperties":false,"required":["kind","text","color"],
                    "properties":{"kind":{"const":"monogram"},"text":{"type":"string","minLength":1,"maxLength":32},"color":color}}
            ]}
        }})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_topics_normalize_titles_without_splitting_a_character_or_reusing_an_id() {
        let group = ThreadGroup::from_title("  Build\n\t \0 Review  ");
        assert_eq!(group.name, "Build Review");
        assert_ne!(ThreadGroup::from_title(&group.name).id, group.id);
        assert!(group.validate().is_ok());
        assert_eq!(ThreadGroup::from_title("\n\0").name, "Thread group");
        let prefix = "a".repeat(79);
        assert_eq!(
            ThreadGroup::from_title(&format!("{prefix}e\u{301}X")).name,
            prefix
        );
        assert_eq!(
            ThreadGroup::from_title(&"😀".repeat(41)).name,
            "😀".repeat(40)
        );
    }

    #[test]
    fn monograms_keep_conjuncts_and_vowel_signs_with_their_letters() {
        for glyph in [
            "क्ष",
            "ক্ষ",
            "ਕ੍ਸ",
            "ક્ષ",
            "କ୍ଷ",
            "క్ష",
            "ಕ್ಷ",
            "ಸ್ತ್ರೀ",
            "ക്ഷ",
            "ក្ម",
            "ក្\u{17a2}",
            "ක\u{0dca}\u{200d}ෂ",
            "ක\u{200d}\u{0dca}ෂ",
            "က္က",
            "ကား",
            "\u{11315}\u{1134d}\u{11337}",
            "\u{1a20}\u{1a60}\u{1a21}",
            "ท\u{0e4d}า",
            "ຄ\u{0ecd}າ",
            "\u{1100}\u{1100}",
        ] {
            assert!(monogram(&glyph.repeat(2)), "{glyph:?}");
            assert!(!monogram(&format!("{glyph}AB")), "{glyph:?}");
        }
        assert!(!monogram("क्षक्षक्ष"));
        for pair in ["क्\u{200c}ष", "അന്\u{200d}", "ಕಕ", "ਅA"] {
            assert!(monogram(pair), "{pair:?}");
            assert!(!monogram(&format!("{pair}B")), "{pair:?}");
        }
    }

    #[test]
    fn monograms_count_visible_characters_instead_of_code_points() {
        let valid = |text: &str| {
            ThreadGroup {
                id: "review".into(),
                name: "Review".into(),
                icon: Some(GroupIcon::Monogram {
                    text: text.into(),
                    color: "blue".into(),
                }),
            }
            .validate()
            .is_ok()
        };
        for text in ["e\u{301}2", "हिं", "β界", "3A"] {
            assert!(valid(text), "{text:?}");
        }
        for text in ["", "\u{301}a", "AB3", "AB\n", "A.", "a🚲", "1 2"] {
            assert!(!valid(text), "{text:?}");
        }
        assert!(!valid(&format!("a{}", "\u{301}".repeat(32))));
    }
}
