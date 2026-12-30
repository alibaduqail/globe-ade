//! How every search in Globe compares text: the command bar, Files, the list of
//! spaces and the files behind `@`.
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use std::ops::Range;

/// Text in the one form that searches compare. Capitals don't count, and neither do
/// the marks on Latin letters and the shape of quotes and dashes, because not every
/// keyboard has them. How a letter is stored doesn't count either: macOS can hand
/// out `ガ` in two parts where a keyboard types one, and `ＡＢＣ` is also typed as
/// `ABC`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Key(String);

impl Key {
    pub fn new(text: &str) -> Self {
        let whole = ComposingNormalizerBorrowed::new_nfkc().normalize(text);
        let lower = whole.to_lowercase();
        Self(match lower.is_ascii() {
            true => lower,
            false => plain(&lower),
        })
    }

    /// Whether it has all of the other in one piece.
    pub fn holds(&self, other: &Self) -> bool {
        self.0.contains(&other.0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Each word on its own.
    pub fn words(&self) -> Vec<Self> {
        let words = self.0.split_whitespace();
        words.map(|word| Self(word.into())).collect()
    }
}

/// Takes the marks off Latin letters only: `ガ` without its marks is another letter.
fn plain(text: &str) -> String {
    let parts = DecomposingNormalizerBorrowed::new_nfd();
    let mut plain = String::with_capacity(text.len());
    let mut buffer = [0; 4];
    for c in text.chars() {
        match c {
            _ if c.is_ascii() => plain.push(c),
            // Unicode takes these for letters of their own, and writes a capital İ with a
            // dot that stays when it becomes a small letter.
            'ł' => plain.push('l'),
            'đ' => plain.push('d'),
            'ø' => plain.push('o'),
            '\u{307}' if plain.ends_with('i') => {}
            '‘' | '’' | '‚' | 'ʼ' => plain.push('\''),
            '“' | '”' | '„' => plain.push('"'),
            '‐' | '‑' | '‒' | '–' | '—' => plain.push('-'),
            _ => {
                let letter = parts.normalize(c.encode_utf8(&mut buffer));
                match letter.chars().next().filter(char::is_ascii_alphabetic) {
                    Some(letter) => plain.push(letter),
                    None => plain.push(c),
                }
            }
        }
    }
    plain
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether the texts together hold every word of the query.
pub(crate) fn matches(query: &Key, texts: &[&Key]) -> bool {
    let mut words = query.0.split_whitespace();
    words.all(|word| texts.iter().any(|text| text.0.contains(word)))
}

/// Whether a word of the name starts with the query.
pub(crate) fn starts_a_word(query: &Key, name: &Key) -> bool {
    let mut found = name.0.match_indices(&query.0);
    found.any(|(at, _)| !name.0[..at].ends_with(char::is_alphanumeric))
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

/// Every place in `text` that holds the whole query, in the order of the text.
/// Each whitespace character counts as a space. In `markdown`, the signs around bold
/// words and code don't come between a word and the next, because nobody sees
/// them.
pub(crate) fn places(query: &Key, text: &str, markdown: bool) -> Vec<Range<usize>> {
    let Key(query) = query;
    let query = query.trim().replace(char::is_whitespace, " ");
    if query.is_empty() {
        return Vec::new();
    }
    let signs = ['*', '`'];
    let unseen = markdown && text.contains(signs) && !query.contains(signs);
    if text.is_ascii() && !unseen {
        let text = text.to_ascii_lowercase().replace(char::is_whitespace, " ");
        let found = text.match_indices(&query);
        return found.map(|(at, _)| at..at + query.len()).collect();
    }
    // The text as it is compared, and which letter each of its bytes is from.
    let (mut compared, mut from) = (String::new(), Vec::new());
    let mut rest = text.char_indices().peekable();
    while let Some((start, c)) = rest.next() {
        let mut end = start + c.len_utf8();
        if unseen && signs.contains(&c) {
            continue;
        }
        if c.is_whitespace() {
            compared.push(' ');
        } else if c.is_ascii() && rest.peek().is_none_or(|(_, next)| next.is_ascii()) {
            compared.push(c.to_ascii_lowercase());
        } else {
            // A letter goes with the marks that are stored after it.
            let mut letter = Key::new(&text[start..end]).0;
            while let Some((at, next)) = rest.peek().copied().filter(|(_, c)| !c.is_ascii()) {
                let longer = Key::new(&text[start..at + next.len_utf8()]).0;
                if longer == letter.clone() + &Key::new(next.encode_utf8(&mut [0; 4])).0 {
                    break;
                }
                (letter, end) = (longer, at + next.len_utf8());
                rest.next();
            }
            compared.push_str(&letter);
        }
        from.resize(compared.len(), (start, end));
    }
    let found = compared.match_indices(&query);
    let found = found.map(|(at, _)| from[at].0..from[at + query.len() - 1].1);
    let mut found: Vec<_> = found.collect();
    // One sign can stand for several, such as `…` for three dots.
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::{Key, matches, places, rank};

    #[test]
    fn a_text_gives_the_places_of_what_is_in_it() {
        let found = |query: &str, text: &str, markdown| -> Vec<String> {
            let places = places(&Key::new(query), text, markdown).into_iter();
            places.map(|place| text[place].to_owned()).collect()
        };
        assert_eq!(found("rye", "Rye bread, rye", false), ["Rye", "rye"]);
        assert_eq!(found("mül", "Herr Mu\u{308}ller", false), ["Mu\u{308}l"]);
        assert_eq!(found("mul", "Herr Müller", false), ["Mül"]);
        assert_eq!(found("don't", "We don’t store it", false), ["don’t"]);
        assert_eq!(found("istan", "In İstanbul", false), ["İstan"]);
        assert_eq!(found(".", "Wait… go.", false), ["…", "."]);
        assert_eq!(found("ガ", "カ\u{3099}ラス", false), ["カ\u{3099}"]);
        assert_eq!(found("k", "カ é k", false), ["k"]);
        assert_eq!(found("two lines", "on two\nlines", false), ["two\nlines"]);
        assert_eq!(
            found("test 日本語", "test\n日本語", false),
            ["test\n日本語"]
        );
        assert_eq!(found("a b", "a\u{2028}b", false), ["a\u{2028}b"]);
        assert_eq!(found("a\u{2028}b", "a\tb", false), ["a\tb"]);
        // Bold words read on into the next.
        assert_eq!(found("rye bread", "**rye** bread", true), ["rye** bread"]);
        assert_eq!(found("**rye", "**rye** bread", true), ["**rye"]);
        assert!(found(" ", "a b", false).is_empty());
    }

    #[test]
    fn a_name_matches_however_its_letters_are_stored() {
        // On the left as a Mac stores it, on the right as a keyboard types it.
        for (stored, typed) in [
            ("カ\u{3099}ラス棚.md", "ガラス"),
            ("Mu\u{308}ller.txt", "mül"),
            ("cafe\u{301}", "CAFÉ"),
            ("Café corner", "cafe"),
            ("İstanbul", "istanbul"),
            ("Łódź", "lodz"),
            ("Đà Nẵng", "da nang"),
            ("Øresund", "oresund"),
            ("9:00–17:00", "9:00-17:00"),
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
