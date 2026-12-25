//! A tool call's input as a person reads it: text with its real line breaks,
//! and invisible characters written out.
//!
//! The user approves what this shows, so every field of the input is in it,
//! also the ones globe doesn't know. A field gets a place of its own only when
//! that place shows all of it, and every other one is listed by name, in the
//! order the input has them.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::ops::Range;
use std::path::{Component, Path};

use serde_json::Value;

use crate::{
    claude,
    runtime::codex,
    session::{Ask, Grant, ItemContent, ToolInput, Turn},
};

mod words;
pub use words::changed_words;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The file a call works on. `name` says what happens to it, if it says.
    File,
    /// A field, under `name`.
    Field,
    /// A line that an edit leaves as it was.
    Same,
    Removed,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub tone: Tone,
    pub name: Option<String>,
    pub text: String,
}

/// The blocks that show `input`. A file inside one of `folders` is named from
/// there.
pub fn blocks(input: &Value, folders: &[&Path]) -> Vec<Block> {
    let mut out = Vec::new();
    let Value::Object(input) = input else {
        flatten(&mut out, "input".into(), input);
        return out;
    };
    // The fields that have a place of their own. The rest are listed by name.
    let mut taken = Vec::new();
    let text = |name: &str| input.get(name).and_then(Value::as_str);

    let named = claude::FILES
        .into_iter()
        .filter(|name| text(name).is_some());
    let files = named.count();
    for name in claude::FILES {
        if let Some(path) = text(name) {
            let label = (files > 1).then_some(name);
            push(&mut out, Tone::File, label, within(path, folders));
            taken.push(name);
        }
    }

    let command = text("command");
    if command.is_some() {
        taken.push("command");
    }
    let [old, new] = claude::EDIT;
    let edit = match (text(old), text(new)) {
        (Some(a), Some(b)) if !(a.is_empty() && b.is_empty()) => {
            taken.extend(claude::EDIT);
            Some((a, b))
        }
        _ => None,
    };
    let changes = input.get("changes").and_then(codex::items::changes);
    if changes.is_some() {
        taken.push("changes");
    }
    let fields = || {
        input
            .iter()
            .filter(|(name, _)| !taken.contains(&name.as_str()))
    };

    // Short fields come first, so that a flag such as one that turns the
    // sandbox off can't sit below a long command.
    let long = |value: &Value| match value {
        Value::Object(map) => !map.is_empty(),
        Value::Array(list) => !list.is_empty(),
        Value::String(text) => text.trim_end_matches('\n').contains('\n'),
        _ => false,
    };
    for (name, value) in fields().filter(|(_, value)| !long(value)) {
        flatten(&mut out, name.clone(), value);
    }
    if let Some(command) = command {
        push(&mut out, Tone::Field, Some("command"), command);
    }
    if let Some((old, new)) = edit {
        difference(&mut out, old, new);
    }
    for change in changes.into_iter().flatten() {
        changed(&mut out, change, folders);
    }
    for (name, value) in fields().filter(|(_, value)| long(value)) {
        flatten(&mut out, name.clone(), value);
    }
    out
}

/// One short line that says what a call did.
pub fn summary(input: &Value, folders: &[&Path]) -> String {
    if let Some(command) = input["command"].as_str() {
        return line(command);
    }
    let files: Vec<_> = claude::files(input)
        .chain(codex::items::files(input))
        .map(|path| within(path, folders))
        .collect();
    if !files.is_empty() {
        return line(&files.join(", "));
    }
    let known = claude::SUMMARY
        .iter()
        .find_map(|name| input[*name].as_str());
    let any = || input.as_object()?.values().find_map(Value::as_str);
    known.or_else(any).map(line).unwrap_or_default()
}

/// What kind of work a call does, in the order a [`tally`] names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Work {
    Edit,
    Command,
    Read,
    Search,
    Web,
    Agent,
    Other,
}

/// How a call went, as far as the words for it depend on that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Went {
    Underway,
    Done,
    /// It ended in an error, or nobody knows how it ended.
    Failed,
    /// It was kept from running.
    Refused,
}

impl Work {
    pub fn of(tool: &str) -> Self {
        match tool {
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "Edit files" => Self::Edit,
            "Bash" | "Shell" => Self::Command,
            "Read" => Self::Read,
            "Grep" | "Glob" => Self::Search,
            "WebFetch" | "WebSearch" | "Web search" => Self::Web,
            "Task" | "Agent" => Self::Agent,
            _ => Self::Other,
        }
    }

    /// The verb before what one call works on, or `None` where the tool's own
    /// name says more. A command that failed did run.
    pub fn verb(self, went: Went) -> Option<&'static str> {
        let [doing, done, failed, refused] = match self {
            Self::Edit => ["Editing", "Edited", "Tried to edit", "Didn’t edit"],
            Self::Command => ["Running", "Ran", "Ran", "Didn’t run"],
            Self::Read => ["Reading", "Read", "Tried to read", "Didn’t read"],
            Self::Search => [
                "Searching for",
                "Searched for",
                "Tried to search for",
                "Didn’t search for",
            ],
            Self::Web | Self::Agent | Self::Other => return None,
        };
        Some(match went {
            Went::Underway => doing,
            Went::Done => done,
            Went::Failed => failed,
            Went::Refused => refused,
        })
    }

    /// Whether a [`tally`] of what was done counts such a call. After a reply, a
    /// call that is under way runs in the background, and it was started.
    pub fn counts(self, went: Went) -> bool {
        match went {
            Went::Underway | Went::Done => true,
            Went::Failed => !matches!(self, Self::Edit | Self::Read | Self::Search),
            Went::Refused => false,
        }
    }

    fn count(self, n: usize, alone: bool) -> String {
        let s = if n == 1 { "" } else { "s" };
        match self {
            Self::Edit => format!("edited {n} file{s}"),
            Self::Command => format!("ran {n} command{s}"),
            Self::Read => format!("read {n} file{s}"),
            Self::Search => format!("searched {n} time{s}"),
            Self::Web => format!("used the web {n} time{s}"),
            Self::Agent => format!("asked {n} agent{s}"),
            Self::Other if alone => format!("used {n} tool{s}"),
            Self::Other => format!("used {n} other tool{s}"),
        }
    }
}

/// One line that says what several calls did, from the work and the files of
/// each. A file that was read or edited twice counts once.
pub fn tally<'a>(calls: impl IntoIterator<Item = (Work, &'a [String])>) -> String {
    let mut counts = BTreeMap::<Work, (BTreeSet<&str>, usize)>::new();
    for (work, files) in calls {
        let (names, others) = counts.entry(work).or_default();
        match files {
            files if !files.is_empty() && matches!(work, Work::Edit | Work::Read) => {
                names.extend(files.iter().map(String::as_str));
            }
            _ => *others += 1,
        }
    }
    let alone = counts.len() == 1;
    let parts: Vec<_> = counts
        .into_iter()
        .map(|(work, (names, others))| work.count(names.len() + others, alone))
        .collect();
    let mut line = parts.join(", ");
    if let Some(first) = line.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    line
}

/// What the agent asks, as one short question. It only tells threads apart in a
/// list. The user answers what [`blocks`] shows.
pub fn asks(ask: &Ask, folders: &[&Path]) -> String {
    let (tool, input, description) = match ask {
        Ask::Question { questions, .. } => {
            let first = questions.first().map(|question| line(&question.text));
            return first.unwrap_or_else(|| "Has a question".into());
        }
        Ask::Permission {
            tool,
            input,
            description,
            ..
        } => (tool, input, description),
    };
    let subject = summary(input, folders);
    let verb = match Work::of(tool) {
        Work::Edit => "Edit",
        Work::Command => "Run",
        Work::Read => "Read",
        Work::Search => "Search for",
        Work::Web | Work::Agent | Work::Other => return format!("Use {}?", line(tool)),
    };
    // An agent describes a command in fewer words than the command has.
    let said = description.as_deref().map(line).unwrap_or_default();
    let what = match Work::of(tool) {
        Work::Command if !said.is_empty() => said,
        _ => format!("{verb} {subject}"),
    };
    format!("{}?", what.trim_end_matches(['?', '.', ' ']))
}

/// What a running turn is doing now. It changes with the step, not with each
/// word that arrives.
pub fn step(turn: &Turn, folders: &[&Path]) -> String {
    // Calls that run at the same time are the last ones, so a long turn costs
    // no more than a short one.
    let underway = turn.items.iter().rev().take(16).find_map(|item| {
        let ItemContent::ToolCall(call) = &item.content else {
            return None;
        };
        (call.result.is_none() && !call.refused()).then_some(call)
    });
    let Some(call) = underway else {
        let writes = turn.items.last().map(|item| &item.content);
        return match writes {
            Some(ItemContent::Text(_)) => "Writing".into(),
            _ => "Thinking".into(),
        };
    };
    let subject = match &call.input {
        ToolInput::Complete(input) => summary(input, folders),
        ToolInput::Partial(_) => String::new(),
    };
    match Work::of(&call.name).verb(Went::Underway) {
        Some(verb) => format!("{verb} {subject}").trim_end().to_owned(),
        None if subject.is_empty() => format!("Using {}", line(&call.name)),
        None => subject,
    }
}

/// The first line of `text` that says something, with its spaces collapsed so
/// that they can't push anything to another part of the row.
pub fn line(text: &str) -> String {
    const LONGEST: usize = 200;
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let Some(first) = lines.next() else {
        return String::new();
    };
    let end = first.floor_char_boundary(LONGEST);
    let more = end < first.len() || lines.next().is_some();
    let shown = visible(&first[..end]);
    let mut shown: Vec<&str> = shown.split([' ', '\t']).filter(|w| !w.is_empty()).collect();
    if more {
        shown.push("…");
    }
    shown.join(" ")
}

/// What a grant covers, in words: what may be done, then the command, path or
/// host it may be done to. It must not read as narrower than it is.
pub fn grant(grant: &Grant) -> (String, Option<String>) {
    let whole = |text: &str| Some(visible(text).into_owned());
    // A name or a path stays on one line, so it can't pass for two.
    let name = |text: &str| visible(text).replace('\n', "\\n");
    match grant {
        Grant::Tool { tool, rule } => {
            let rule = rule.as_deref();
            // Claude Code reads `*` as any text, and `//` as the root folder.
            let path = rule.map(|r| {
                r.strip_prefix('/')
                    .filter(|p| p.starts_with('/'))
                    .unwrap_or(r)
            });
            match (tool.as_str(), rule) {
                ("Bash", None) => ("Run any command".into(), None),
                ("Bash", Some(r)) if r.contains('*') || r.ends_with(":*") => {
                    ("Run commands matching".into(), whole(r))
                }
                ("Bash", Some(r)) => ("Run".into(), whole(r)),
                ("Read", None) => ("Read any file".into(), None),
                ("Read", Some(_)) => ("Read files matching".into(), path.and_then(whole)),
                ("Edit" | "Write", None) => ("Change any file".into(), None),
                ("Edit" | "Write", Some(_)) => {
                    ("Change files matching".into(), path.and_then(whole))
                }
                (tool, None) => (format!("Use {} with any input", name(tool)), None),
                (tool, Some(r)) => (format!("Use {} for", name(tool)), whole(r)),
            }
        }
        Grant::Folder(folder) => ("Read files in".into(), Some(name(folder))),
        // The commands are the ones Claude Code's permission modes page lists.
        Grant::Edits => (
            "Edit files, and run mkdir, touch, rm, rmdir, mv, cp and sed, in this thread’s \
             folder and any folder listed here"
                .into(),
            None,
        ),
        Grant::Files(files) => {
            let files: Vec<String> = files.iter().map(|file| name(file)).collect();
            ("Change or delete".into(), Some(files.join("\n")))
        }
        Grant::Command { command, folder } => (
            format!("Run this again in {}", name(folder)),
            whole(command),
        ),
        Grant::Host { host, protocol } => (
            "Connect to".into(),
            Some(format!("{} ({})", name(host), name(protocol))),
        ),
    }
}

/// Writes out the characters that don't show, or that change which way the
/// text around them runs. Newlines and tabs stay.
pub fn visible(text: &str) -> Cow<'_, str> {
    match written_out(text) {
        (_, places) if places.is_empty() => text.into(),
        (shown, _) => shown.into(),
    }
}

/// [`visible`] text with the places of what was written out, which tell it from
/// the same words in the text itself.
pub fn written_out(text: &str) -> (String, Vec<Range<usize>>) {
    let mut shown = String::with_capacity(text.len());
    let mut places = Vec::new();
    let mut before = None;
    for (i, c) in text.char_indices() {
        let start = shown.len();
        if !hidden(c) || joins(before, c, text[i + c.len_utf8()..].chars().next()) {
            shown.push(c);
        } else if c == '\r' {
            shown.push_str("\\r");
        } else {
            let _ = write!(shown, "\\u{{{:x}}}", u32::from(c));
        }
        if shown.len() - start != c.len_utf8() {
            places.push(start..shown.len());
        }
        before = Some(c);
    }
    (shown, places)
}

/// Whether a joiner is part of how this is spelled. Emoji are joined into one,
/// and Persian and the scripts of India need both joiners inside words. Between
/// other letters they can only deceive.
fn joins(before: Option<char>, c: char, after: Option<char>) -> bool {
    let (Some(before), Some(after)) = (before, after) else {
        return false;
    };
    let emoji = |c| {
        matches!(c, '\u{2190}'..='\u{21ff}' | '\u{2300}'..='\u{27bf}' | '\u{2b00}'..='\u{2bff}'
            | '\u{1f000}'..='\u{1faff}')
    };
    // Scripts whose letters take another shape beside each other.
    let script = |c| match c {
        '\u{600}'..='\u{6ff}' | '\u{750}'..='\u{77f}' | '\u{8a0}'..='\u{8ff}' => Some(0),
        // Each of them has 128 places: Devanagari, Bengali and so on to Sinhala.
        '\u{900}'..='\u{dff}' => Some(u32::from(c) / 128),
        _ => None,
    };
    let spelled = matches!(c, '\u{200c}' | '\u{200d}') && script(before).is_some();
    // Many emoji have a mark after them that asks for the coloured picture.
    let joined = c == '\u{200d}' && (emoji(before) || before == '\u{fe0f}') && emoji(after);
    joined || spelled && script(before) == script(after)
}

fn hidden(c: char) -> bool {
    match c {
        '\n' | '\t' => false,
        // Soft hyphen, fillers and joiners that take no room.
        '\u{ad}' | '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{3164}'
        | '\u{ffa0}' => true,
        // Marks of direction, zero widths and line separators.
        '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' => true,
        '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' => true,
        // Tags and supplementary selectors can carry a whole hidden sentence.
        '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e007f}' | '\u{e0100}'..='\u{e01ef}' => true,
        c => c.is_control(),
    }
}

/// `path` from the folder that holds it. Anywhere else it stays whole.
fn within<'a>(path: &'a str, folders: &[&Path]) -> &'a str {
    let inside = |folder: &&Path| {
        let rest = Path::new(path).strip_prefix(folder).ok()?;
        let plain = rest
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        rest.to_str().filter(|rest| plain && !rest.is_empty())
    };
    folders.iter().find_map(inside).unwrap_or(path)
}

fn push(out: &mut Vec<Block>, tone: Tone, name: Option<&str>, text: &str) {
    out.push(Block {
        tone,
        // A name stays on one line, so it can't pass for another field.
        name: name.map(|name| visible(name).replace('\n', "\\n")),
        text: visible(text.strip_suffix('\n').unwrap_or(text)).into_owned(),
    });
}

/// One block for each value in `value`, named by the way to it.
fn flatten(out: &mut Vec<Block>, name: String, value: &Value) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, value) in map {
                flatten(out, format!("{name}.{key}"), value);
            }
        }
        Value::Array(list) if !list.is_empty() => {
            for (i, value) in list.iter().enumerate() {
                flatten(out, format!("{name}[{i}]"), value);
            }
        }
        Value::String(text) if text.is_empty() => push(out, Tone::Field, Some(&name), "\"\""),
        Value::String(text) => push(out, Tone::Field, Some(&name), text),
        other => push(out, Tone::Field, Some(&name), &other.to_string()),
    }
}

/// Lines of one tone, each behind the mark that says which it is.
fn marked(out: &mut Vec<Block>, tone: Tone, mark: &str, lines: &[&str]) {
    if lines.is_empty() {
        return;
    }
    let text: Vec<_> = lines.iter().map(|line| format!("{mark}{line}")).collect();
    out.push(Block {
        tone,
        name: None,
        text: visible(&text.join("\n")).into_owned(),
    });
}

fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    }
}

/// What an edit takes out and puts in, between the lines it leaves alone at
/// its two ends.
fn difference(out: &mut Vec<Block>, old: &str, new: &str) {
    // A newline that ends both is not a line. One that ends only one is a change.
    let (old, new) = match (old.strip_suffix('\n'), new.strip_suffix('\n')) {
        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => (a, b),
        _ => (old, new),
    };
    let (old, new) = (lines(old), lines(new));
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    marked(out, Tone::Same, "  ", &old[..start]);
    marked(out, Tone::Removed, "- ", &old[start..old.len() - end]);
    marked(out, Tone::Added, "+ ", &new[start..new.len() - end]);
    marked(out, Tone::Same, "  ", &old[old.len() - end..]);
}

/// One file of a Codex change.
fn changed(out: &mut Vec<Block>, change: codex::items::Change, folders: &[&Path]) {
    use codex::items::How;
    let (label, tone) = match change.how {
        How::Added => (Some("new file"), Some((Tone::Added, "+ "))),
        How::Deleted => (Some("deleted"), Some((Tone::Removed, "- "))),
        How::Updated | How::Unsaid => (None, None),
    };
    push(out, Tone::File, label, within(&change.path, folders));
    if let Some(to) = &change.moved_to {
        push(out, Tone::Field, Some("moves to"), within(to, folders));
    }
    for (name, value) in &change.rest {
        flatten(out, name.clone(), value);
    }
    let diff = change.diff.strip_suffix('\n').unwrap_or(&change.diff);
    let diff = lines(diff);
    if let Some((tone, mark)) = tone {
        marked(out, tone, mark, &diff);
        return;
    }
    // An update comes as a unified diff, which has its own marks.
    let of = |line: &&str| match line.as_bytes().first() {
        Some(b'+') => Tone::Added,
        Some(b'-') => Tone::Removed,
        _ => Tone::Same,
    };
    for run in diff.chunk_by(|a, b| of(a) == of(b)) {
        marked(out, of(&run[0]), "", run);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Block, Tone, Work, asks, blocks, step, summary, tally, visible, written_out,
    };
    use crate::session::{Ask, BlockContent, Command, Event, Session};
    use serde_json::{Value, json};
    use std::path::Path;

    const FOLDER: &str = "/work/tree";

    #[test]
    fn a_request_is_one_short_question() {
        let ask = |tool: &str, input: Value, description: Option<&str>| {
            let ask = Ask::Permission {
                tool: tool.into(),
                input,
                description: description.map(Into::into),
                grants: Vec::new(),
            };
            asks(&ask, &[Path::new(FOLDER)])
        };
        let command = json!({"command": "cargo test --locked"});
        assert_eq!(
            ask("Bash", command.clone(), Some("Run tests")),
            "Run tests?"
        );
        assert_eq!(ask("Bash", command, None), "Run cargo test --locked?");
        let file = json!({"file_path": "/work/tree/src/hours.ts"});
        // The CLI describes an edit by the file's name, which says less.
        assert_eq!(ask("Write", file, Some("hours.ts")), "Edit src/hours.ts?");
        assert_eq!(
            ask("mcp__mail__send", json!({}), None),
            "Use mcp__mail__send?"
        );
        let question = json!({"Question": {
            "questions": [{"text": "Which closing time?", "header": null, "options": [], "multi_select": false}],
            "input": {},
        }});
        let question: Ask = serde_json::from_value(question).unwrap();
        assert_eq!(asks(&question, &[]), "Which closing time?");
    }

    #[test]
    fn a_step_changes_with_the_work_and_not_with_each_word() {
        let mut session = Session::new();
        session.apply(Event::Sent(Command::Prompt("Go".into())));
        let now = |session: &Session| step(&session.turns()[0], &[Path::new(FOLDER)]);
        assert_eq!(now(&session), "Thinking");
        let mut say = |number: u64, content: BlockContent| {
            session.apply(Event::BlockCompleted {
                block: serde_json::from_value(number.into()).unwrap(),
                content,
                aborted: false,
            });
            now(&session)
        };
        assert_eq!(say(1, BlockContent::Text("I will look".into())), "Writing");
        let read = json!({"ToolCall": {
            "call": "c1", "name": "Read", "input": {"file_path": "/work/tree/a.rs"},
        }});
        assert_eq!(
            say(2, serde_json::from_value(read).unwrap()),
            "Reading a.rs"
        );
    }

    /// Each block as one string, such as `timeout: 5` or `removed| - old`.
    fn shown(input: Value) -> Vec<String> {
        let text = |block: Block| {
            let tone = match block.tone {
                Tone::File => "file| ",
                Tone::Field => "",
                Tone::Same => "same| ",
                Tone::Removed => "removed| ",
                Tone::Added => "added| ",
            };
            let name = block.name.map_or(String::new(), |name| name + ": ");
            format!("{tone}{name}{}", block.text)
        };
        let folders = [Path::new(FOLDER)];
        blocks(&input, &folders).into_iter().map(text).collect()
    }

    fn line(input: Value) -> String {
        summary(&input, &[Path::new(FOLDER)])
    }

    #[test]
    fn a_command_keeps_its_line_breaks_and_every_other_field_is_listed_first() {
        let input = json!({
            "command": "set -e\nfor f in *; do\n\techo \"$f\"\ndone",
            "dangerouslyDisableSandbox": true,
            "description": "List files",
            "timeout": 5000,
        });
        assert_eq!(
            shown(input.clone()),
            [
                "dangerouslyDisableSandbox: true",
                "description: List files",
                "timeout: 5000",
                "command: set -e\nfor f in *; do\n\techo \"$f\"\ndone",
            ]
        );
        assert_eq!(line(input), "set -e …");
    }

    #[test]
    fn an_edit_shows_its_file_from_the_folder_and_only_the_lines_that_change() {
        let input = json!({
            "file_path": "/work/tree/src/retry.py",
            "new_string": "def wait():\n    return 2\n    # twice\n# end\n",
            "old_string": "def wait():\n    return 1\n# end\n",
            "replace_all": false,
        });
        assert_eq!(
            shown(input.clone()),
            [
                "file| src/retry.py",
                "replace_all: false",
                "same|   def wait():",
                "removed| -     return 1",
                "added| +     return 2\n+     # twice",
                "same|   # end",
            ]
        );
        assert_eq!(line(input), "src/retry.py");
    }

    #[test]
    fn a_new_file_shows_its_path_and_content() {
        let input = json!({ "file_path": "/work/tree/a.txt", "content": "one\ntwo\n" });
        assert_eq!(shown(input), ["file| a.txt", "content: one\ntwo"]);
    }

    #[test]
    fn a_path_is_shortened_only_when_it_stays_inside_the_folder() {
        for path in [
            "/etc/passwd",
            "/work/tree/../secret",
            "/work/tree-2/a",
            "/work/tree",
            "src/a.rs",
        ] {
            assert_eq!(line(json!({ "file_path": path })), path);
        }
    }

    #[test]
    fn nothing_is_left_out_when_a_field_is_not_what_was_expected() {
        let input = json!({
            "changes": [],
            "command": ["rm", "-rf"],
            "empty": "",
            "file_path": 3,
            "nested": { "list": [{ "text": "a\nb" }], "none": {} },
            "nothing": null,
            "old_string": "kept",
        });
        assert_eq!(
            shown(input),
            [
                "changes: []",
                "empty: \"\"",
                "file_path: 3",
                "nothing: null",
                "old_string: kept",
                "command[0]: rm",
                "command[1]: -rf",
                "nested.list[0].text: a\nb",
                "nested.none: {}",
            ]
        );
        assert_eq!(shown(json!(["a"])), ["input[0]: a"]);
    }

    #[test]
    fn invisible_and_direction_characters_are_written_out() {
        let text = "a\u{202e}b\u{2066}c\u{200b}d\u{1b}[2Ke\rf\u{7f}\u{85}\u{e0041}\n\tg é 🙂 عربي";
        assert_eq!(
            visible(text),
            "a\\u{202e}b\\u{2066}c\\u{200b}d\\u{1b}[2Ke\\rf\\u{7f}\\u{85}\\u{e0041}\n\tg é 🙂 عربي"
        );
        let input = json!({
            "command": "ls \u{202e}",
            "fi\u{200f}eld\nname": "x\u{0}",
            "file_path": "/work/tree/\u{202e}txt.exe",
            "new_string": "a\u{feff}",
            "old_string": "a",
        });
        assert_eq!(
            shown(input.clone()),
            [
                "file| \\u{202e}txt.exe",
                "fi\\u{200f}eld\\nname: x\\u{0}",
                "command: ls \\u{202e}",
                "removed| - a",
                "added| + a\\u{feff}",
            ]
        );
        assert_eq!(line(input), "ls \\u{202e}");
    }

    #[test]
    fn joiners_stay_where_they_are_spelling_and_nowhere_else() {
        for text in ["👨‍👩‍👧‍👦", "🏳️‍🌈 🧑🏽‍💻 ❤️‍🔥", "می‌خواهم", "क्‍ष", "ශ්‍රී"]
        {
            assert_eq!(visible(text), text);
        }
        for (text, shown) in [
            ("us\u{200d}er", "us\\u{200d}er"),
            ("a\u{200c}م", "a\\u{200c}م"),
            ("م\u{200c}", "م\\u{200c}"),
            ("👨\u{200d}a", "👨\\u{200d}a"),
            ("👨\u{200d}\u{202e}👩", "👨\\u{200d}\\u{202e}👩"),
            ("می\u{200f}خواهم", "می\\u{200f}خواهم"),
        ] {
            assert_eq!(visible(text), shown);
        }
    }

    #[test]
    fn what_was_written_out_is_told_from_the_same_words_in_the_text() {
        let (shown, places) = written_out("\\u{202e} \u{202e}é\r\n");
        assert_eq!(shown, "\\u{202e} \\u{202e}é\\r\n");
        let places: Vec<_> = places.into_iter().map(|place| &shown[place]).collect();
        assert_eq!(places, ["\\u{202e}", "\\r"]);
    }

    #[test]
    fn codex_changes_show_each_file_and_its_lines() {
        let input = json!({ "changes": [
            { "path": "/work/tree/new.rs", "kind": { "type": "add" }, "diff": "-x\ny\n" },
            { "path": "/work/tree/old.rs", "kind": { "type": "delete" }, "diff": "z\n" },
            {
                "path": "/work/tree/a.rs",
                "kind": { "type": "update", "move_path": "/work/tree/b.rs" },
                "diff": "@@ -1 +1 @@\n-one\n+two\n",
                "mode": "755",
            },
            { "path": "c.rs", "kind": { "type": "chmod" }, "diff": "" },
        ]});
        assert_eq!(
            shown(input.clone()),
            [
                "file| new file: new.rs",
                "added| + -x\n+ y",
                "file| deleted: old.rs",
                "removed| - z",
                "file| a.rs",
                "moves to: b.rs",
                "mode: 755",
                "same| @@ -1 +1 @@",
                "removed| -one",
                "added| +two",
                "file| c.rs",
                "kind.type: chmod",
            ]
        );
        assert_eq!(line(input), "new.rs, old.rs, a.rs, c.rs");
    }

    #[test]
    fn a_tally_counts_each_kind_of_work_and_each_file_once() {
        let files = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let said = |calls: &[(&str, &[&str])]| {
            let calls: Vec<_> = calls
                .iter()
                .map(|(tool, names)| (Work::of(tool), files(names)))
                .collect();
            tally(calls.iter().map(|(work, names)| (*work, &names[..])))
        };
        let calls: [(&str, &[&str]); 7] = [
            ("Bash", &[]),
            ("Read", &["a.rs"]),
            ("Read", &["a.rs"]),
            ("Read", &["b.rs"]),
            ("Edit files", &["a.rs", "c.rs"]),
            ("Shell", &[]),
            ("Grep", &[]),
        ];
        assert_eq!(
            said(&calls),
            "Edited 2 files, ran 2 commands, read 2 files, searched 1 time"
        );
        assert_eq!(said(&[("mcp__maps__find", &[])]), "Used 1 tool");
        let mixed = said(&[("Bash", &[]), ("mcp__maps__find", &[])]);
        assert_eq!(mixed, "Ran 1 command, used 1 other tool");
        assert_eq!(said(&[]), "");
    }

    #[test]
    fn a_summary_is_one_short_line() {
        assert_eq!(
            line(json!({ "pattern": "fn main", "path": "src" })),
            "fn main"
        );
        assert_eq!(line(json!({ "path": "src/a" })), "src/a");
        assert_eq!(line(json!({ "command": "\n\necho   a\t\tb" })), "echo a b");
        let long = line(json!({ "query": "é".repeat(500) }));
        assert_eq!(long, format!("{} …", "é".repeat(100)));
        assert_eq!(line(json!({ "count": 3 })), "");
    }
}
