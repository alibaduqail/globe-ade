//! Bounded, cancellable search of the same working files the reader can open.
use super::{Checkout, Fault, MAX_BYTES, Stop, Tracked, active, relative, text};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

const SCAN_TIME: Duration = Duration::from_millis(250);
const MAX_FILES: usize = 1024;
const MAX_SCAN_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 4096;
const MAX_LINES_PER_FILE: usize = 100;
const MAX_RANGES: usize = 128;
const RESPONSE_BUDGET: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Input {
    cwd: String,
    query: String,
    limit: usize,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
}

pub(super) struct Search {
    expression: Regex,
    limit: usize,
    fallback: bool,
}

impl Search {
    pub(super) fn parse(payload: Value) -> Result<(String, Self), Fault> {
        let input: Input = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        if input.query.is_empty()
            || input.query.encode_utf16().count() > 256
            || !(1..=500).contains(&input.limit)
        {
            return Err(Fault::Invalid);
        }
        let compile = |pattern: &str| {
            RegexBuilder::new(pattern)
                .case_insensitive(!input.case_sensitive)
                .size_limit(512 * 1024)
                .dfa_size_limit(512 * 1024)
                .nest_limit(32)
                .build()
        };
        let build = |pattern: &str| {
            // Validate before wrapping. Unmatched groups must not be able to
            // change the boundary assertions around a whole-word expression.
            let plain = compile(pattern)?;
            if !input.whole_word {
                return Ok(plain);
            }
            compile(&format!(
                r"(?:\b{{start-half}}|\b)(?:{pattern})(?:\b{{end-half}}|\b)"
            ))
        };
        let pattern = input.use_regex.then(|| build(&input.query).ok()).flatten();
        let fallback = input.use_regex && pattern.is_none();
        let expression = match pattern {
            Some(expression) => expression,
            None => build(&regex::escape(&input.query)).map_err(|_| Fault::Invalid)?,
        };
        Ok((
            input.cwd,
            Self {
                expression,
                limit: input.limit,
                fallback,
            },
        ))
    }

    fn ranges(&self, line: &str, deadline: Instant, truncated: &mut bool) -> Vec<Value> {
        // The wire indexes UTF-16 code units. Advance from the last match so
        // many hits on a long line still take a single conversion pass.
        let mut ranges = Vec::new();
        let (mut cursor, mut units) = (0, 0);
        for hit in self.expression.find_iter(line) {
            if ranges.len() >= MAX_RANGES || Instant::now() >= deadline {
                *truncated = true;
                break;
            }
            let start = units + line[cursor..hit.start()].encode_utf16().count();
            units = start + hit.as_str().encode_utf16().count();
            cursor = hit.end();
            ranges.push(json!({"start":start,"end":units}));
        }
        ranges
    }

    pub(super) fn collect(
        &self,
        checkout: &Checkout,
        tracked: &Tracked,
        stop: &Stop,
    ) -> Result<Value, Fault> {
        let deadline = Instant::now() + SCAN_TIME;
        let links: HashSet<_> = tracked.links.iter().chain(&tracked.repositories).collect();
        let mut matches = Vec::new();
        let mut truncated = false;
        let mut bytes = MAX_SCAN_BYTES;
        let mut response = RESPONSE_BUDGET;
        for (index, path) in tracked.files.iter().enumerate() {
            active(stop)?;
            if index >= MAX_FILES || Instant::now() >= deadline {
                truncated = true;
                break;
            }
            let Some(name) = path.to_str() else { continue };
            if !relative(name) || links.contains(path) {
                continue;
            }
            let Ok((file, before)) = checkout.regular(path) else {
                continue;
            };
            if before.len() > MAX_BYTES {
                truncated = true;
                continue;
            }
            if before.len() > bytes {
                truncated = true;
                break;
            }
            bytes -= before.len();
            let contents = match text(&file, before.len()) {
                Ok(text) => text,
                Err(Fault::Unsupported) => continue,
                Err(error) => return Err(error),
            };
            let first = matches.len();
            let mut done = false;
            for (number, line) in contents.lines().enumerate() {
                active(stop)?;
                if Instant::now() >= deadline {
                    done = true;
                    break;
                }
                if line.len() > MAX_LINE_BYTES {
                    truncated = true;
                    continue;
                }
                let ranges = self.ranges(line, deadline, &mut truncated);
                if ranges.is_empty() {
                    continue;
                }
                if matches.len() - first >= MAX_LINES_PER_FILE {
                    truncated = true;
                    break;
                }
                let cost = name.len() + line.len() + 32 * ranges.len() + 96;
                if matches.len() >= self.limit || cost > response {
                    done = true;
                    break;
                }
                response -= cost;
                matches.push(json!({"path":name,"lineNumber":number+1,"lineContent":line,"matchRanges":ranges}));
            }
            if matches.len() != first {
                checkout.verify_file(path, &before)?;
            }
            if done {
                truncated = true;
                break;
            }
        }
        let mut result = json!({"truncated":truncated});
        result["matches"] = Value::Array(matches);
        if self.fallback {
            result["regexFallbackError"] =
                json!("Invalid or oversized expression. Showing literal matches.");
        }
        Ok(result)
    }
}
