//! Jira keeps rich text as a tree. Globe reads all of it, and writes the part of Markdown
//! below. A text that does not survive both ways is never overwritten.
use serde_json::{Value, json};

fn plain(text: &str) -> Value {
    json!({"type":"text","text":text})
}

/// The next run of code, bold text or a link: where it starts, its node, and where it ends.
fn mark(text: &str) -> Option<(usize, Value, usize)> {
    let pair = |sign: &str| -> Option<(usize, usize, usize)> {
        let start = text.find(sign)?;
        let inside = start + sign.len();
        let end = inside + text[inside..].find(sign)?;
        (end > inside).then_some((start, inside, end))
    };
    let code = pair("`").map(|(start, inside, end)| {
        let node = json!({"type":"text","text":&text[inside..end],"marks":[{"type":"code"}]});
        (start, node, end + 1)
    });
    let strong = pair("**").and_then(|(start, inside, end)| {
        let words = &text[inside..end];
        (words.trim() == words).then(|| {
            let node = json!({"type":"text","text":words,"marks":[{"type":"strong"}]});
            (start, node, end + 2)
        })
    });
    let link = text.find("](https://").and_then(|middle| {
        let start = text[..middle].rfind('[')?;
        let words = &text[start + 1..middle];
        let address = middle + 2;
        let end = address + text[address..].find([')', ' '])?;
        (!words.is_empty() && text[end..].starts_with(')')).then(|| {
            let mark = json!({"type":"link","attrs":{"href":&text[address..end]}});
            let node = json!({"type":"text","text":words,"marks":[mark]});
            (start, node, end + 1)
        })
    });
    [code, strong, link]
        .into_iter()
        .flatten()
        .min_by_key(|(start, ..)| *start)
}

fn inline(mut text: &str) -> Vec<Value> {
    let mut nodes = Vec::new();
    while let Some((start, node, end)) = mark(text) {
        if start > 0 {
            nodes.push(plain(&text[..start]));
        }
        nodes.push(node);
        text = &text[end..];
    }
    if !text.is_empty() {
        nodes.push(plain(text));
    }
    nodes
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let text = line.get(level..)?.strip_prefix(' ')?;
    ((1..=6).contains(&level) && !text.trim().is_empty()).then_some((level, text))
}

fn bullet(line: &str) -> Option<&str> {
    line.strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .filter(|text| !text.is_empty())
}

fn ordered(line: &str) -> Option<(u64, &str)> {
    let (number, text) = line.split_once(". ")?;
    (number.len() <= 9 && number.bytes().all(|b| b.is_ascii_digit()) && !text.is_empty())
        .then(|| number.parse().ok())?
        .map(|number| (number, text))
}

fn item(text: &str) -> Value {
    json!({"type":"listItem","content":[{"type":"paragraph","content":inline(text)}]})
}

pub(super) fn from_markdown(markdown: &str) -> Value {
    let text = markdown.replace("\r\n", "\n");
    let mut lines = text.lines().peekable();
    let mut blocks = Vec::new();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(language) = line.strip_prefix("```") {
            let mut code = Vec::new();
            for line in lines.by_ref() {
                if line == "```" {
                    break;
                }
                code.push(line);
            }
            let code = code.join("\n");
            let mut block = json!({"type":"codeBlock","content":[]});
            if !code.is_empty() {
                block["content"] = json!([plain(&code)]);
            }
            if !language.trim().is_empty() {
                block["attrs"] = json!({"language":language.trim()});
            }
            blocks.push(block);
        } else if let Some((level, text)) = heading(line) {
            blocks.push(json!({"type":"heading","attrs":{"level":level},"content":inline(text)}));
        } else if let Some(text) = bullet(line) {
            let mut items = vec![item(text)];
            while let Some(text) = lines.peek().and_then(|line| bullet(line)) {
                items.push(item(text));
                lines.next();
            }
            blocks.push(json!({"type":"bulletList","content":items}));
        } else if let Some((first, text)) = ordered(line) {
            let mut items = vec![item(text)];
            while let Some((_, text)) = lines.peek().and_then(|line| ordered(line)) {
                items.push(item(text));
                lines.next();
            }
            let mut block = json!({"type":"orderedList","content":items});
            if first != 1 {
                block["attrs"] = json!({"order":first});
            }
            blocks.push(block);
        } else {
            let mut nodes = inline(line);
            while let Some(line) = lines.next_if(|line| {
                !line.trim().is_empty()
                    && !line.starts_with("```")
                    && heading(line).is_none()
                    && bullet(line).is_none()
                    && ordered(line).is_none()
            }) {
                nodes.push(json!({"type":"hardBreak"}));
                nodes.extend(inline(line));
            }
            blocks.push(json!({"type":"paragraph","content":nodes}));
        }
    }
    json!({"type":"doc","version":1,"content":blocks})
}

fn children(node: &Value) -> &[Value] {
    node["content"].as_array().map_or(&[], Vec::as_slice)
}

/// Deeper trees than any real description. The rest is left out.
const DEPTH: usize = 40;

fn leaf(node: &Value, depth: usize) -> String {
    let attrs = &node["attrs"];
    let said = |key: &str| attrs[key].as_str().unwrap_or_default().to_owned();
    match node["type"].as_str().unwrap_or_default() {
        "text" => {
            let mut text = node["text"].as_str().unwrap_or_default().to_owned();
            for mark in node["marks"].as_array().into_iter().flatten() {
                text = match mark["type"].as_str() {
                    Some("code") => format!("`{text}`"),
                    Some("strong") => format!("**{text}**"),
                    Some("em") => format!("*{text}*"),
                    Some("strike") => format!("~~{text}~~"),
                    Some("link") => format!(
                        "[{text}]({})",
                        mark["attrs"]["href"].as_str().unwrap_or_default()
                    ),
                    _ => text,
                };
            }
            text
        }
        "hardBreak" => "\n".into(),
        "mention" | "status" => said("text"),
        "emoji" => attrs["text"]
            .as_str()
            .map_or_else(|| said("shortName"), str::to_owned),
        "inlineCard" | "blockCard" | "embedCard" => said("url"),
        "media" | "mediaInline" => "(attachment)".into(),
        _ if depth == 0 => String::new(),
        _ => children(node).iter().map(|n| leaf(n, depth - 1)).collect(),
    }
}

fn indented(text: &str) -> String {
    text.replace('\n', "\n  ")
}

fn block(node: &Value, depth: usize) -> String {
    if depth == 0 {
        return String::new();
    }
    let list = |marker: &dyn Fn(u64) -> String| {
        (0..)
            .zip(children(node))
            .map(|(index, item)| {
                let inner: Vec<_> = children(item).iter().map(|n| block(n, depth - 1)).collect();
                format!("{}{}", marker(index), indented(&inner.join("\n")))
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    match node["type"].as_str().unwrap_or_default() {
        "heading" => {
            let level = node["attrs"]["level"].as_u64().unwrap_or(1).clamp(1, 6) as usize;
            format!("{} {}", "#".repeat(level), leaf(node, depth))
        }
        "bulletList" => list(&|_| "- ".into()),
        "orderedList" => {
            let first = node["attrs"]["order"].as_u64().unwrap_or(1);
            list(&|index| format!("{}. ", first.saturating_add(index)))
        }
        "taskList" => children(node)
            .iter()
            .map(|item| {
                let done = if item["attrs"]["state"] == "DONE" {
                    "x"
                } else {
                    " "
                };
                format!("- [{done}] {}", leaf(item, depth))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "codeBlock" => format!(
            "```{}\n{}\n```",
            node["attrs"]["language"].as_str().unwrap_or_default(),
            leaf(node, depth)
        ),
        "tableRow" => children(node)
            .iter()
            .map(|cell| blocks(cell, depth - 1).replace('\n', " "))
            .collect::<Vec<_>>()
            .join(" | "),
        "table" => children(node)
            .iter()
            .map(|row| block(row, depth - 1))
            .collect::<Vec<_>>()
            .join("\n"),
        "rule" => "---".into(),
        "blockquote" | "panel" => format!("> {}", blocks(node, depth - 1).replace('\n', "\n> ")),
        "paragraph" | "text" | "hardBreak" | "mention" | "status" | "emoji" | "inlineCard"
        | "blockCard" | "embedCard" | "media" | "mediaInline" => leaf(node, depth),
        _ => blocks(node, depth - 1),
    }
}

fn blocks(node: &Value, depth: usize) -> String {
    children(node)
        .iter()
        .map(|n| block(n, depth))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) fn to_markdown(document: &Value) -> String {
    match document.as_str() {
        Some(text) => text.into(),
        None => blocks(document, DEPTH),
    }
}

/// Jira adds ids and standard values of its own, which say nothing about the text.
fn bare(node: &Value) -> Value {
    match node {
        Value::Object(map) => {
            let mut map: serde_json::Map<_, _> =
                map.iter().map(|(k, v)| (k.clone(), bare(v))).collect();
            let list = map.get("type").is_some_and(|kind| kind == "orderedList");
            if let Some(Value::Object(attrs)) = map.get_mut("attrs") {
                attrs.remove("localId");
                if list && attrs.get("order").is_some_and(|order| order == 1) {
                    attrs.remove("order");
                }
                if attrs.is_empty() {
                    map.remove("attrs");
                }
            }
            Value::Object(map)
        }
        Value::Array(list) => list.iter().map(bare).collect(),
        other => other.clone(),
    }
}

pub(super) fn editable(document: &Value) -> bool {
    document.is_null() || bare(document) == from_markdown(&to_markdown(document))
}
