//! The stdio MCP bridge that an agent starts for its board.

use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    process::{self, ExitCode},
    sync::mpsc,
    thread,
    time::Duration,
};

use serde_json::{Value, json};

use crate::socket::same_user;

const LINE_LIMIT: u64 = 256 * 1024;
/// How long an answer that is under way may take once the agent is gone.
const GRACE: Duration = Duration::from_secs(1);

/// The next message of the agent, or what is wrong with its line. The rest of a
/// line over the limit is skipped, not kept.
fn message(reader: &mut impl BufRead) -> io::Result<Option<Result<Value, &'static str>>> {
    let mut bytes = Vec::new();
    let mut start = reader.by_ref().take(LINE_LIMIT + 1);
    start.read_until(b'\n', &mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() as u64 > LINE_LIMIT {
        if bytes.last() != Some(&b'\n') {
            reader.skip_until(b'\n')?;
        }
        return Ok(Some(Err("The line is longer than 256 KiB.")));
    }
    let message = serde_json::from_slice(&bytes).ok();
    let message = message.filter(Value::is_object);
    Ok(Some(message.ok_or("The line is no JSON object.")))
}

pub(crate) fn line(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    reader.take(LINE_LIMIT + 1).read_until(b'\n', &mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() as u64 > LINE_LIMIT || bytes.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid board line.",
        ));
    }
    Ok(Some(bytes))
}

pub(crate) fn write_line(writer: &mut impl Write, value: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() as u64 >= LINE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Board line is too long.",
        ));
    }
    send(writer, bytes)
}

fn send(writer: &mut impl Write, mut bytes: Vec<u8>) -> io::Result<()> {
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()
}

/// Runs `globe board <socket>` without starting a window. It ends soon after
/// its stdin closes, also when the host never answers a call.
pub fn main(socket: &Path) -> ExitCode {
    let key = env::var("GLOBE_BOARD_KEY").unwrap_or_default();
    // ponytail: with 64 messages waiting behind a call, the end of stdin shows
    // only once the call is answered. Count bytes instead if an agent does that.
    let (messages, waiting) = mpsc::sync_channel(64);
    let stdin = thread::Builder::new().name("stdin".into()).spawn(move || {
        let mut stdin = io::stdin().lock();
        while let Ok(Some(message)) = message(&mut stdin) {
            if messages.send(message).is_err() {
                return;
            }
        }
        drop(messages);
        thread::sleep(GRACE);
        process::exit(0);
    });
    if stdin.is_err() {
        return ExitCode::FAILURE;
    }
    match serve(socket, &key, waiting, &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn serve(
    socket: &Path,
    key: &str,
    messages: mpsc::Receiver<Result<Value, &'static str>>,
    output: &mut impl Write,
) -> io::Result<()> {
    let mut host = connect(socket, key).ok();
    let mut serial = 0_u64;
    for message in messages {
        let message = match message {
            Ok(message) => message,
            Err(wrong) => {
                let error = json!({"code":-32700,"message":wrong});
                let reply = json!({"jsonrpc":"2.0","id":null,"error":error});
                send(output, serde_json::to_vec(&reply)?)?;
                continue;
            }
        };
        let Some(id) = message.get("id") else {
            continue;
        };
        let params = message.get("params").unwrap_or(&Value::Null);
        let response = match message.get("method").and_then(Value::as_str) {
            Some("initialize") => json!({"result":{
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-03-26"),
                "capabilities":{"tools":{}}, "serverInfo":{"name":"globe","version":env!("CARGO_PKG_VERSION")}
            }}),
            Some("ping") => json!({"result":{}}),
            Some("tools/list") => {
                if host
                    .as_ref()
                    .is_some_and(|(writer, _, _)| !connected(writer))
                {
                    host = None;
                }
                json!({"result":{"tools":host.as_ref().map(|h| h.2.clone()).unwrap_or_else(|| json!([]))}})
            }
            Some("tools/call") if !params.get("name").is_some_and(Value::is_string) => {
                json!({"error":{"code":-32602,"message":"Name the tool to call."}})
            }
            Some("tools/call") => {
                serial = serial.saturating_add(1);
                let request = json!({"id":serial,"tool":params.get("name"),"arguments":params.get("arguments").cloned().unwrap_or_else(|| json!({}))});
                let answer = host.as_mut().and_then(|(writer, reader, _)| {
                    write_line(writer, &request).ok()?;
                    let response: Value = serde_json::from_slice(&line(reader).ok()??).ok()?;
                    (response.get("id").and_then(Value::as_u64) == Some(serial)).then_some(response)
                });
                if answer.is_none() {
                    host = None;
                }
                let text = answer
                    .as_ref()
                    .and_then(|a| a.get("text").and_then(Value::as_str))
                    .unwrap_or("The Globe board is unavailable.");
                let error = answer
                    .as_ref()
                    .and_then(|a| a.get("error").and_then(Value::as_bool))
                    .unwrap_or(true);
                json!({"result":{"content":[{"type":"text","text":text}],"isError":error}})
            }
            _ => json!({"error":{"code":-32601,"message":"Method not found"}}),
        };
        let mut response = response;
        if let Some(object) = response.as_object_mut() {
            object.insert("jsonrpc".into(), json!("2.0"));
            object.insert("id".into(), id.clone());
        }
        // No limit here: an answer that the host could send must get through.
        send(output, serde_json::to_vec(&response)?)?;
    }
    Ok(())
}

fn connect(socket: &Path, key: &str) -> io::Result<(UnixStream, BufReader<UnixStream>, Value)> {
    let mut writer = UnixStream::connect(socket)?;
    same_user(&writer)?;
    writer.set_read_timeout(Some(Duration::from_secs(10)))?;
    writer.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(writer.try_clone()?);
    write_line(&mut writer, &json!({"key":key}))?;
    let reply: Value = serde_json::from_slice(
        &line(&mut reader)?.ok_or_else(|| io::Error::other("Board closed."))?,
    )?;
    writer.set_read_timeout(None)?;
    let tools = reply
        .get("tools")
        .filter(|v| v.is_array())
        .cloned()
        .unwrap_or_else(|| json!([]));
    Ok((writer, reader, tools))
}

fn connected(stream: &UnixStream) -> bool {
    let mut byte = [0_u8; 1];
    match rustix::net::recv(
        stream,
        byte.as_mut_slice(),
        rustix::net::RecvFlags::PEEK | rustix::net::RecvFlags::DONTWAIT,
    ) {
        Ok((_, size)) => size != 0,
        Err(error) => error == rustix::io::Errno::AGAIN || error == rustix::io::Errno::INTR,
    }
}
