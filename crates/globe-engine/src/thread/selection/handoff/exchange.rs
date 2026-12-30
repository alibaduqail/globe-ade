//! Insert one editable exchange without enabling automatic history sharing.
use super::attached;
use crate::{history::Record, thread::attachment_count};
use globe_core::{claude, readable::visible, session::ItemContent};

const START: &str = "Context from the previous conversation:\n";
const END: &str = "\n[End of previous conversation]\n\n";
const HANDOFF_BYTES: usize = 8_192;

// A previous switch put its own excerpt before the user's request.
pub(super) fn request(prompt: &str) -> &str {
    let Some(history) = prompt.strip_prefix(START) else {
        return prompt;
    };
    if let Some((_, request)) = history.rsplit_once(END) {
        return request;
    }
    // Earlier versions marked the end only when they cut at the 8 KiB UTF-8 boundary.
    if let Some((quoted, request)) = prompt.rsplit_once("… [truncated]\n\n")
        && (HANDOFF_BYTES - 3..=HANDOFF_BYTES).contains(&quoted.len())
    {
        return request;
    }
    prompt
}

fn excerpt(context: &mut String, text: &str, bytes: usize) {
    if text.len() <= bytes {
        context.push_str(text);
        return;
    }
    const CUT: &str = "\n… [truncated]\n";
    let half = (bytes - CUT.len()) / 2;
    context.push_str(&text[..text.floor_char_boundary(half)]);
    context.push_str(CUT);
    context.push_str(&text[text.ceil_char_boundary(text.len() - half)..]);
}

/// An earlier insert is already part of the editable draft.
pub(super) fn inserted(draft: &str) -> bool {
    draft.contains(START) || draft.contains(END)
}

pub(in crate::thread::selection) fn last_exchange(record: &Record) -> Option<String> {
    let (&index, _) = record.sources.last_key_value()?;
    // A summary was for the session that is left behind.
    let turns = record.session.turns().get(..=index)?;
    let index = turns
        .iter()
        .rposition(|turn| !turn.prompt.as_deref().is_some_and(claude::shortens))
        .unwrap_or(index);
    let last = turns.get(index)?;
    let request =
        attached::without_pastes(super::request(last.prompt.as_deref().unwrap_or_default()));
    let request = visible(&request);
    let mut context = String::from(START);
    let mut between = String::new();
    if !request.is_empty() {
        context.push_str("Request: ");
        between.push('\n');
    }
    if !last.pictures.is_empty() {
        let pictures = attachment_count(&last.pictures);
        between.push_str(&format!("(It came with {pictures}, not included here.)\n"));
    }
    if let Some(source) = record
        .sources
        .get(&index)
        .filter(|s| s.external_author.is_some())
    {
        let author = super::author(Some(source));
        between.push_str(&format!("Reply from {author:.160}:\n"));
    }
    let reply = last
        .items
        .iter()
        .filter_map(|item| match &item.content {
            ItemContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let reply = attached::without_pastes(&reply);
    let reply = visible(&reply);
    // Share the budget, letting either side use the other's spare room.
    let bytes = HANDOFF_BYTES - context.len() - between.len() - END.len();
    let reserve = reply.len().min(bytes / 2);
    excerpt(&mut context, &request, bytes - reserve);
    context.push_str(&between);
    let remaining = HANDOFF_BYTES - context.len() - END.len();
    excerpt(&mut context, &reply, remaining);
    context.push_str(END);
    Some(context)
}
