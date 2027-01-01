use super::{Parser, Result};
use std::collections::HashSet;

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$')
}

// What comes before the value of an object entry.
pub(super) enum Key<'a> {
    Name(&'a str),
    // [key]: value. The parser has read [ and reads the rest.
    Computed,
    Spread,
}

impl Parser<'_> {
    pub(super) fn duration(&mut self) -> Result<u32> {
        Self::duration_seconds(&self.fixed_string()?)
    }

    pub(super) fn duration_seconds(value: &str) -> Result<u32> {
        let mut words = value.split_whitespace();
        let n = words
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|n| *n > 0)
            .ok_or("Use a positive whole number in the duration.")?;
        let factor = match (words.next(), words.next()) {
            (Some("second" | "seconds"), None) => 1,
            (Some("minute" | "minutes"), None) => 60,
            (Some("hour" | "hours"), None) => 3_600,
            (Some("day" | "days"), None) => 86_400,
            _ => return Err("Use seconds, minutes, hours or days for the duration.".into()),
        };
        n.checked_mul(factor)
            .ok_or_else(|| "The duration is too long.".into())
    }

    pub(super) fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    pub(super) fn trivia(&mut self) {
        loop {
            let tail = self.text[self.at..].trim_start();
            self.at = self.text.len() - tail.len();
            if tail.starts_with("//") {
                self.at += tail
                    .find(['\n', '\r', '\u{2028}', '\u{2029}'])
                    .unwrap_or(tail.len());
            } else if let Some(end) = tail.strip_prefix("/*").and_then(|s| s.find("*/")) {
                self.at += end + 4;
            } else {
                break;
            }
        }
    }

    pub(super) fn eat(&mut self, token: &str) -> bool {
        self.trivia();
        let Some(after) = self.rest().strip_prefix(token) else {
            return false;
        };
        if token.ends_with(word) && after.starts_with(word) {
            return false;
        }
        self.at += token.len();
        true
    }

    pub(super) fn expect(&mut self, token: &str) -> Result<()> {
        if !self.eat(token) {
            return Err(format!("Expected {token}."));
        }
        Ok(())
    }

    pub(super) fn close(&mut self) -> Result<()> {
        self.eat(",");
        self.expect(")")
    }

    pub(super) fn rest_closes(&mut self) -> bool {
        self.trivia();
        self.rest().starts_with(')')
    }

    pub(super) fn yield_star(&mut self) -> Result<()> {
        let start = self.at;
        self.trivia();
        if self.text[start..self.at].contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return Err("Keep yield and * on the same line.".into());
        }
        self.expect("*")
    }

    pub(super) fn ident(&mut self) -> Result<String> {
        self.trivia();
        let rest = self.rest();
        if !rest.starts_with(word) || rest.starts_with(|c: char| c.is_ascii_digit()) {
            return Err("Expected an identifier.".into());
        }
        let n = rest.find(|c| !word(c)).unwrap_or(rest.len());
        if n > 128 {
            return Err("Use identifiers of at most 128 bytes.".into());
        }
        let id = rest[..n].to_owned();
        self.at += n;
        Ok(id)
    }

    pub(super) fn number(&mut self) -> Result<serde_json::Number> {
        self.trivia();
        let tail = self.rest();
        // Stop at an operator, so 1+2 is a sum and not one malformed number.
        let digits = |from: usize| {
            tail[from..]
                .find(|c: char| !c.is_ascii_digit())
                .map_or(tail.len(), |n| from + n)
        };
        let mut n = digits(usize::from(tail.starts_with('-')));
        if tail[n..].starts_with('.') {
            n = digits(n + 1);
        }
        if tail[n..].starts_with(['e', 'E']) {
            n += 1;
            n = digits(n + usize::from(tail[n..].starts_with(['-', '+'])));
        }
        let number = tail[..n]
            .parse()
            .map_err(|_| "Expected a finite JSON number.")?;
        self.at += n;
        Ok(number)
    }

    pub(super) fn take_char(&mut self) -> Result<char> {
        let c = self.rest().chars().next().ok_or("Unclosed string.")?;
        self.at += c.len_utf8();
        Ok(c)
    }

    pub(super) fn escape(&mut self) -> Result<char> {
        match self.take_char()? {
            c @ ('\\' | '/' | '"' | '\'' | '$' | '`') => Ok(c),
            'r' => Ok('\r'),
            'n' => Ok('\n'),
            't' => Ok('\t'),
            'b' => Ok('\u{8}'),
            'f' => Ok('\u{c}'),
            'u' => {
                let hex = self
                    .rest()
                    .get(..4)
                    .ok_or("Expected four hexadecimal digits.")?;
                let c = u32::from_str_radix(hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or("Use a valid Unicode character.")?;
                self.at += 4;
                Ok(c)
            }
            c => Err(format!("Unsupported escape \\{c}.")),
        }
    }

    pub(super) fn string(&mut self) -> Result<String> {
        self.trivia();
        if !self.rest().starts_with(['\'', '"']) {
            return Err("Expected a quoted string literal.".into());
        }
        let quote = self.take_char()?;
        let mut s = String::new();
        loop {
            match self.take_char()? {
                c if c == quote => return Ok(s),
                '\\' => s.push(self.escape()?),
                '\r' | '\n' => return Err("Use a template literal for multiline text.".into()),
                c => s.push(c),
            }
        }
    }

    pub(super) fn fields(
        &mut self,
        mut parse: impl FnMut(&mut Self, &str) -> Result<()>,
    ) -> Result<()> {
        self.entries(|p, key| match key {
            Key::Name(key) => parse(p, key),
            Key::Computed | Key::Spread => {
                Err("Write each option out. Spread only inside values.".into())
            }
        })
    }

    // The shorthand {name} parses name as a value.
    pub(super) fn entries(
        &mut self,
        mut parse: impl FnMut(&mut Self, Key<'_>) -> Result<()>,
    ) -> Result<()> {
        self.expect("{")?;
        let mut seen = HashSet::new();
        let mut count = 0;
        while !self.eat("}") {
            count += 1;
            if count > 64 {
                return Err("Use at most 64 fields in an object.".into());
            }
            if self.eat("...") {
                parse(self, Key::Spread)?;
            } else if self.eat("[") {
                parse(self, Key::Computed)?;
            } else {
                let start = self.at;
                let quoted = self.rest().starts_with(['\'', '"']);
                let key = if quoted {
                    self.string()?
                } else {
                    self.ident()?
                };
                if !seen.insert(key.clone()) {
                    return Err(format!("Duplicate field {key}."));
                }
                self.trivia();
                if !quoted && self.rest().starts_with([',', '}']) {
                    self.at = start;
                } else {
                    self.expect(":")?;
                }
                parse(self, Key::Name(&key))?;
            }
            if !self.eat(",") {
                return self.expect("}");
            }
        }
        Ok(())
    }

    pub(super) fn list<T>(&mut self, parse: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        self.expect("[")?;
        self.comma_list("]", parse)
    }

    pub(super) fn comma_list<T>(
        &mut self,
        end: &str,
        mut parse: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut items = vec![];
        while !self.eat(end) {
            if items.len() >= 256 {
                return Err("Use at most 256 items in a literal array.".into());
            }
            items.push(parse(self)?);
            if !self.eat(",") {
                self.expect(end)?;
                break;
            }
        }
        Ok(items)
    }
}
