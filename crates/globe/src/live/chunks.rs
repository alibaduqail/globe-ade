//! Keep a single growing paragraph, code fence or terminal dump from turning
//! into a single enormous list item. A streaming update replaces only its last
//! chunk. At completion the authoritative text replaces the stream.

use gpui::SharedString;

const BYTES: usize = 3072;
const LINES: usize = 64;

#[derive(Default)]
pub(super) struct Chunks {
    pub parts: Vec<SharedString>,
    // Source offset and open fence at the start of the *last* chunk.
    tail: usize,
    fence: Option<SharedString>,
}

impl Chunks {
    pub fn plain(text: &str) -> Self {
        let mut chunks = Self::default();
        chunks.extend(text, false);
        chunks
    }

    pub fn extend(&mut self, source: &str, markdown: bool) {
        self.parts.pop();
        let mut rest = &source[self.tail..];
        while !rest.is_empty() {
            let n = boundary(rest);
            let piece = &rest[..n];
            self.parts.push(match &self.fence {
                Some(open) => format!("{open}\n{piece}").into(),
                None => piece.to_owned().into(),
            });
            if n == rest.len() {
                break;
            }
            if markdown {
                for line in piece.lines() {
                    self.track_fence(line);
                }
            }
            self.tail += n;
            rest = &rest[n..];
        }
    }

    // Continue a large Markdown fence in the next independently parsed
    // fragment. A shorter run inside the fence does not close it.
    fn track_fence(&mut self, line: &str) {
        let line = line.trim();
        if !line.starts_with("~~~") && !line.starts_with("```") {
            return;
        }
        if let Some(open) = &self.fence {
            let marker = open.as_bytes()[0];
            let len = open.bytes().take_while(|c| *c == marker).count();
            if line.len() >= len && line.bytes().all(|c| c == marker) {
                self.fence = None;
            }
        } else {
            self.fence = Some(line.to_owned().into());
        }
    }
}

fn boundary(text: &str) -> usize {
    let prefix = &text[..text.floor_char_boundary(BYTES)];
    if let Some((i, _)) = prefix.match_indices('\n').nth(LINES - 1) {
        return i + 1;
    }
    if prefix.len() == text.len() {
        return prefix.len();
    }
    prefix
        .rfind("\n\n")
        .map(|i| i + 2)
        .or_else(|| prefix.rfind('\n').map(|i| i + 1))
        .unwrap_or(prefix.len())
}

#[cfg(test)]
mod tests {
    use super::{BYTES, Chunks};

    #[test]
    fn long_utf8_output_is_lossless_and_only_the_last_part_is_rebuilt() {
        let mut text = "🍊a".repeat(10_000);
        let mut chunks = Chunks::plain(&text);
        let first = chunks.parts[0].clone();
        text.push_str(&"\n".repeat(1000));
        chunks.extend(&text, false);
        assert_eq!(first.as_ptr(), chunks.parts[0].as_ptr());
        assert!(chunks.parts.iter().all(|c| c.len() <= BYTES));
        assert_eq!(
            chunks.parts.iter().map(|s| s.as_str()).collect::<String>(),
            text
        );
    }

    #[test]
    fn overflow_continues_and_then_leaves_a_code_fence() {
        let mut text = format!("````rust\n{}\n```\n", "fn run() {}\n".repeat(96));
        let mut chunks = Chunks::default();
        chunks.extend(&text, true);
        text.push_str(&"fn run() {}\n".repeat(90));
        text.push_str("````\n");
        text.push_str(&"**after**\n".repeat(180));
        chunks.extend(&text, true);
        assert!(chunks.parts[1].starts_with("````rust\n"));
        assert!(chunks.parts[2].starts_with("````rust\n"));
        assert!(chunks.parts.last().unwrap().starts_with("**after**"));
    }
}
