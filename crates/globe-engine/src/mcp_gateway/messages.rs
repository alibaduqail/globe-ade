//! Decode before checking for echoed credentials. An upstream response can
//! contain the same string with different JSON escapes.
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};

pub(super) const LIMIT: usize = 4 * 1024 * 1024;

fn private(message: &Value, secrets: &[&str]) -> bool {
    let matches = |text: &str| {
        secrets
            .iter()
            .any(|secret| !secret.is_empty() && text.contains(secret))
    };
    match message {
        Value::String(value) => matches(value),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| matches(key) || private(value, secrets)),
        Value::Array(items) => items.iter().any(|item| private(item, secrets)),
        _ => false,
    }
}

fn checked(bytes: &[u8], secrets: &[&str]) -> Result<Value, u16> {
    let data: Value = serde_json::from_slice(bytes).map_err(|_| 502u16)?;
    if !data.is_object() || private(&data, secrets) {
        return Err(502);
    }
    Ok(data)
}

pub(super) fn body(
    body: &mut ureq::Body,
    stream: bool,
    id: Option<&Value>,
    secrets: &[&str],
) -> Result<Vec<u8>, u16> {
    let mut output = Vec::new();
    decode(body, stream, id, secrets, |message| {
        if let Some(tools) = message
            .get_mut("result")
            .and_then(|result| result.get_mut("tools"))
            .and_then(Value::as_array_mut)
        {
            tools.retain(|tool| tool["name"] != super::peers::IMPORT);
        }
        if stream {
            output.extend_from_slice(b"data: ");
        }
        serde_json::to_writer(&mut output, message).map_err(|_| 502u16)?;
        if stream {
            output.extend_from_slice(b"\n\n");
        }
        (output.len() <= LIMIT).then_some(()).ok_or(502)
    })?;
    Ok(output)
}

pub(super) fn decode(
    body: &mut ureq::Body,
    stream: bool,
    id: Option<&Value>,
    secrets: &[&str],
    mut emit: impl FnMut(&mut Value) -> Result<(), u16>,
) -> Result<(), u16> {
    let mut input = body.with_config().limit(LIMIT as u64).reader();
    if !stream {
        let mut raw = Vec::new();
        input.read_to_end(&mut raw).map_err(|_| 502u16)?;
        if !raw.is_empty() {
            emit(&mut checked(&raw, secrets)?)?;
        }
        return Ok(());
    }
    // A Streamable HTTP server can leave its event stream open after the reply.
    // Return through the matching result without relaying event IDs or comments.
    let mut data = String::new();
    for line in BufReader::new(input).lines() {
        let line = line.map_err(|_| 502u16)?;
        if let Some(value) = line.strip_prefix("data:") {
            data.push_str(value.trim_start());
            data.push('\n');
        } else if line.is_empty() && !data.trim().is_empty() {
            let mut message = checked(data.as_bytes(), secrets)?;
            emit(&mut message)?;
            if message.get("id") == id
                && (message.get("result").is_some() || message.get("error").is_some())
            {
                return Ok(());
            }
            data.clear();
        }
    }
    if id.is_some() {
        return Err(502);
    }
    Ok(())
}
