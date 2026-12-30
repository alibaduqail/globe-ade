use markdown::{ParseOptions, mdast::Node, to_mdast};
use std::ops::Range;

#[derive(Default)]
pub(super) struct Script {
    pub text: String,
    runs: Vec<Run>,
}

struct Run {
    spoken: Range<usize>,
    source: Range<usize>,
}

impl Run {
    fn at(&self, offset: usize, end: bool) -> usize {
        if self.spoken.len() == self.source.len() {
            self.source.start + (offset - self.spoken.start)
        } else if end {
            self.source.end
        } else {
            self.source.start
        }
    }
}

impl Script {
    pub fn prepare(
        source: &str,
        skip_code: bool,
        span: Range<usize>,
    ) -> Result<Self, &'static str> {
        if span.is_empty() || source.get(span.clone()).is_none() {
            return Err("Select some text in the reply.");
        }
        if source.len() > 512 << 10 {
            return Err("This reply is too large to read aloud.");
        }
        let document =
            to_mdast(source, &ParseOptions::gfm()).map_err(|_| "Couldn’t read this reply.")?;
        let mut script = Script::default();
        script.visit(&document, source, skip_code, &span);
        script.text.truncate(script.text.trim_end().len());
        if script.text.is_empty() {
            return Err(if skip_code {
                "No text to read. To include code blocks, turn off Skip code blocks in Voice settings."
            } else {
                "No readable text in this passage."
            });
        }
        Ok(script)
    }

    pub fn source_range(&self, word: Range<usize>) -> Option<Range<usize>> {
        if word.is_empty() || self.text.get(word.clone()).is_none() {
            return None;
        }
        let first = self
            .runs
            .get(self.runs.partition_point(|r| r.spoken.end <= word.start))?;
        let last = self
            .runs
            .get(self.runs.partition_point(|r| r.spoken.end < word.end))?;
        (first.spoken.start <= word.start && last.spoken.start < word.end)
            .then(|| first.at(word.start, false)..last.at(word.end, true))
    }

    fn push(&mut self, value: &str, source: Range<usize>) {
        if !value.is_empty() {
            let start = self.text.len();
            self.text.push_str(value);
            self.runs.push(Run {
                spoken: start..self.text.len(),
                source,
            });
        }
    }

    fn literal(&mut self, source: &str, range: Range<usize>, span: &Range<usize>) {
        let selected = range.start.max(span.start)..range.end.min(span.end);
        if let Some(part) = source.get(selected.clone()) {
            self.push(part, selected);
        }
    }

    // Markdown decodes character references and escapes inside a single Text
    // node. Keep those changes separate so later words still have exact offsets.
    fn text(
        &mut self,
        source: &str,
        mut range: Range<usize>,
        mut value: &str,
        span: &Range<usize>,
    ) {
        while !value.is_empty() && !range.is_empty() {
            let raw = &source[range.clone()];
            if raw == value {
                self.literal(source, range, span);
                return;
            }
            if let Some((size, decoded)) = reference(raw)
                && let Some(rest) = value.strip_prefix(&decoded)
            {
                let end = range.start + size;
                if span.start < end && range.start < span.end {
                    self.push(&decoded, range.start..end);
                }
                range.start = end;
                value = rest;
                continue;
            }
            if raw.starts_with('\\')
                && raw[1..].starts_with(|c: char| c.is_ascii_punctuation())
                && value.starts_with(&raw[1..2])
            {
                range.start += 1;
                self.literal(source, range.start..range.start + 1, span);
                range.start += 1;
                value = &value[1..];
                continue;
            }
            let count = raw
                .char_indices()
                .zip(value.chars())
                .take_while(|((i, c), next)| c == next && (*i == 0 || !matches!(c, '&' | '\\')))
                .last()
                .map_or(0, |((i, c), _)| i + c.len_utf8());
            if count == 0 {
                if span.start <= range.start && range.end <= span.end {
                    self.push(value, range);
                } else {
                    self.literal(source, range, span);
                }
                return;
            }
            self.literal(source, range.start..range.start + count, span);
            range.start += count;
            value = &value[count..];
        }
    }

    fn visit(&mut self, node: &Node, source: &str, skip_code: bool, span: &Range<usize>) {
        let Some(pos) = node.position() else { return };
        if pos.start.offset >= span.end || pos.end.offset <= span.start {
            return;
        }
        let value = match node {
            Node::Text(text) => Some(&text.value),
            Node::InlineCode(code) => Some(&code.value),
            Node::Code(code) if !skip_code => Some(&code.value),
            _ => {
                if let Some(children) = node.children() {
                    for child in children {
                        self.visit(child, source, skip_code, span);
                    }
                }
                None
            }
        };
        if let Some(value) = value {
            let range = pos.start.offset..pos.end.offset;
            if matches!(node, Node::Text(_)) {
                self.text(source, range, value, span);
            } else if let Some(offset) = source[range.clone()].rfind(value) {
                let start = range.start + offset;
                self.literal(source, start..start + value.len(), span);
            } else if span.start <= range.start && range.end <= span.end {
                self.push(value, range);
            } else {
                self.literal(source, range, span);
            }
        }
        if matches!(
            node,
            Node::Paragraph(_)
                | Node::Heading(_)
                | Node::Code(_)
                | Node::Break(_)
                | Node::TableRow(_)
        ) && !self.text.is_empty()
            && !self.text.ends_with('\n')
        {
            self.text.push('\n');
        }
        if matches!(node, Node::TableCell(_)) {
            self.text.push(' ');
        }
    }
}

fn reference(raw: &str) -> Option<(usize, String)> {
    let encoded = raw.strip_prefix('&')?;
    let end = encoded.bytes().take(33).position(|b| b == b';')?;
    let name = &encoded[..end];
    let text = if let Some(number) = name.strip_prefix('#') {
        let (digits, radix) = number
            .strip_prefix(['x', 'X'])
            .map_or((number, 10), |n| (n, 16));
        u32::from_str_radix(digits, radix).ok()?;
        markdown::decode_numeric(digits, radix)
    } else {
        markdown::decode_named(name, true)?
    };
    Some((end + 2, text))
}

#[cfg(test)]
mod tests {
    use super::Script;

    #[test]
    fn speak_the_reply_without_markdown_or_code_blocks() {
        let reply = "# Result\n\nRead **this** [guide](https://private.example) and `config`.\n\n> ~~~rust\n> secret()\n> ~~~\n\n    also secret\n\nDone.";
        let spoken = Script::prepare(reply, true, 0..reply.len()).expect("prose");
        assert_eq!(spoken.text, "Result\nRead this guide and config.\nDone.");
    }

    #[test]
    fn the_second_occurrence_starts_at_the_selected_word_and_stops_at_the_selection_end() {
        let reply = "Café [guide](https://private.example)\n\nRead the second café **guide** now.";
        let start = reply.find("café").expect("lowercase café");
        let end = reply.find("** now").expect("end of bold");
        let selected = Script::prepare(reply, true, start..end).expect("selection");
        assert_eq!(selected.text, "café guide");
        let from = Script::prepare(reply, true, start..reply.len()).expect("read from here");
        assert_eq!(from.text, "café guide now.");
    }

    #[test]
    fn highlight_and_resume_follow_spoken_bytes_across_omitted_text() {
        let source = "Try `cargo test`.\n\n~~~rust\nexample()\n~~~\n\nNext **café**.";
        let script = Script::prepare(source, true, 0..source.len()).expect("words");
        let first = script.text.find("cargo").expect("inline code");
        let word = script.source_range(first..first + 5).expect("cargo");
        assert_eq!(&source[word], "cargo");
        let second = script.text.find("café").expect("word");
        let word = script
            .source_range(second..second + "café".len())
            .expect("café");
        assert_eq!(&source[word], "café");
        let code = Script::prepare(source, false, 0..source.len()).expect("including code");
        assert_eq!(code.text, "Try cargo test.\nexample()\nNext café.");
    }

    #[test]
    fn an_empty_or_code_only_selection_never_falls_back_to_reading_everything() {
        let reply = "Private paragraph.\n\n```js\nobject.secret()";
        let start = reply.find("object").expect("code");
        assert!(Script::prepare(reply, true, start..reply.len()).is_err());
        assert!(Script::prepare(reply, false, start..start).is_err());
    }

    #[test]
    fn a_word_after_a_character_reference_and_a_code_word_resembling_its_language() {
        let source = "City &amp; **park**, river &amp; bank.\n\n```rust\nrust\n```";
        let spoken = Script::prepare(source, false, 0..source.len()).unwrap();
        assert_eq!(spoken.text, "City & park, river & bank.\nrust");
        for label in ["bank", "rust"] {
            let word = spoken.text.find(label).unwrap();
            let raw = source.rfind(label).unwrap();
            assert_eq!(
                spoken.source_range(word..word + label.len()),
                Some(raw..raw + label.len())
            );
            let chosen = Script::prepare(source, false, raw..raw + label.len()).unwrap();
            assert_eq!(chosen.text, label);
        }
    }
}
