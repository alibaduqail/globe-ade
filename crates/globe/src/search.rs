//! How every search in Globe compares text: the command bar, Files, the list of
//! spaces and the files behind `@`.
use icu_normalizer::ComposingNormalizerBorrowed;

/// Text in the one form that searches compare. Capitals don't count. Neither
/// does how a letter is stored: macOS can hand out `ü` and `ガ` in two parts
/// where a keyboard types one, and `ＡＢＣ` is also typed as `ABC`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Key(String);

impl Key {
    pub fn new(text: &str) -> Self {
        let whole = ComposingNormalizerBorrowed::new_nfkc().normalize(text);
        Self(whole.to_lowercase())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Whether the texts together hold every word of the query.
pub(crate) fn matches(query: &Key, texts: &[&Key]) -> bool {
    let mut words = query.0.split_whitespace();
    words.all(|word| texts.iter().any(|text| text.0.contains(word)))
}

/// How well something fits, the best first: its name, how its name starts, a
/// part of its name, then the words around the name, such as its folder.
pub(crate) fn rank(query: &Key, name: &Key, around: &Key) -> Option<u8> {
    let Key(query_text) = query;
    if query.is_empty() || name == query {
        Some(0)
    } else if name.0.starts_with(query_text) {
        Some(1)
    } else if name.0.contains(query_text) {
        Some(2)
    } else {
        matches(query, &[name, around]).then_some(3)
    }
}

#[cfg(test)]
mod tests {
    use super::{Key, matches, rank};

    #[test]
    fn a_name_matches_however_its_letters_are_stored() {
        // On the left as a Mac stores it, on the right as a keyboard types it.
        for (stored, typed) in [
            ("カ\u{3099}ラス棚.md", "ガラス"),
            ("Mu\u{308}ller.txt", "mül"),
            ("cafe\u{301}", "CAFÉ"),
            ("ABC-notes", "ＡＢＣ"),
        ] {
            let (stored, typed) = (Key::new(stored), Key::new(typed));
            assert!(matches(&typed, &[&stored]), "{typed:?}");
            assert!(matches(&stored, &[&stored]));
        }
        assert!(!matches(&Key::new("カラス"), &[&Key::new("ガラス")]));
    }

    #[test]
    fn a_name_comes_before_its_folder() {
        let rank = |name: &str| {
            let around = Key::new(&format!("src/lib/{name}"));
            rank(&Key::new("lib"), &Key::new(name), &around)
        };
        let names = ["lib", "lib.rs", "stdlib.rs", "main.rs"];
        assert_eq!(names.map(rank), [Some(0), Some(1), Some(2), Some(3)]);
    }
}
