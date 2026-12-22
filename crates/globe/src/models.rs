use crate::accounts::{self, Provider};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    process::Stdio,
    sync::mpsc,
    thread,
    time::Duration,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Model {
    pub provider: Provider,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
}

impl Model {
    pub fn label(&self) -> String {
        let provider = match self.provider {
            Provider::Claude => "Claude",
            Provider::Codex => self.backend.as_deref().unwrap_or("Codex"),
        };
        let model = match (self.provider, self.id.as_deref()) {
            (_, None) => "Default",
            (Provider::Claude, Some("sonnet")) => "Sonnet",
            (Provider::Claude, Some("opus")) => "Opus",
            (Provider::Claude, Some("haiku")) => "Haiku",
            (Provider::Claude, Some("fable")) => "Fable",
            (_, Some(id)) => id,
        };
        format!("{provider} · {model}")
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.provider == Provider::Claude && self.backend.is_some() {
            return Err("Select a Claude model without a Codex provider.".into());
        }
        for value in self.id.iter().chain(&self.backend) {
            if value.is_empty()
                || value.len() > 180
                || value.starts_with('-')
                || value.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err("Enter a valid model or provider ID without spaces.".into());
            }
        }
        Ok(())
    }

    pub fn same_provider(&self, other: &Self) -> bool {
        self.provider == other.provider && self.backend == other.backend
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OptionRow {
    pub model: Model,
    pub title: String,
    pub group: String,
    pub efforts: Vec<String>,
    pub is_default: bool,
}

pub(crate) fn builtins() -> Vec<OptionRow> {
    [
        (Provider::Claude, None, "Default"),
        (Provider::Claude, Some("sonnet"), "Sonnet"),
        (Provider::Claude, Some("opus"), "Opus"),
        (Provider::Claude, Some("haiku"), "Haiku"),
        (Provider::Claude, Some("fable"), "Fable"),
        (Provider::Codex, None, "Default"),
    ]
    .into_iter()
    .map(|(provider, id, title)| OptionRow {
        model: Model {
            provider,
            id: id.map(String::from),
            backend: None,
        },
        title: title.into(),
        group: provider.name().into(),
        efforts: vec![],
        is_default: false,
    })
    .collect()
}

pub(crate) fn catalog() -> Result<Vec<OptionRow>, String> {
    let program = Provider::Codex
        .program()
        .ok_or("Install Codex to discover its models.")?;
    let mut child = accounts::command(program)
        .args(["app-server", "--listen", "stdio://"])
        .process_group(0)
        .env_remove("CODEX_THREAD_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "Couldn’t start Codex to list models.")?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(discover(stdin, BufReader::new(stdout)));
    });
    let result = rx.recv_timeout(Duration::from_secs(10));
    let _ = globe_core::process::stop_group(&mut child);
    result
        .map_err(|_| "Model discovery timed out.")?
        .map_err(|_| "Couldn’t load Codex models. Check your CLI and sign-in.".into())
}

fn discover(mut stdin: impl Write, mut stdout: impl BufRead) -> Result<Vec<OptionRow>, ()> {
    let mut rows = builtins();
    let mut id = 0;
    let mut rpc = |method: &str, params: Value| -> Result<Value, ()> {
        id += 1;
        writeln!(
            stdin,
            "{}",
            json!({"id":id,"method":method,"params":params})
        )
        .map_err(|_| ())?;
        stdin.flush().map_err(|_| ())?;
        loop {
            let mut line = String::new();
            if stdout
                .by_ref()
                .take(2 * 1024 * 1024)
                .read_line(&mut line)
                .map_err(|_| ())?
                == 0
                || !line.ends_with('\n')
            {
                return Err(());
            }
            let mut reply: Value = serde_json::from_str(&line).map_err(|_| ())?;
            if reply["id"] == id {
                if method == "initialize" {
                    writeln!(stdin, "{}", json!({"method":"initialized","params":{}}))
                        .map_err(|_| ())?;
                }
                return reply.get_mut("result").map(Value::take).ok_or(());
            }
        }
    };
    rpc(
        "initialize",
        json!({"clientInfo":{"name":"globe","version":env!("CARGO_PKG_VERSION")}}),
    )?;
    let config = rpc("modelProvider/list", json!({})).unwrap_or(Value::Null);
    let default = config["defaultProviderId"].as_str();
    let mut providers = vec![(None, "Codex".to_string())];
    for p in config["data"].as_array().into_iter().flatten() {
        let Some(key) = p["id"].as_str() else {
            continue;
        };
        if Some(key) != default {
            providers.push((
                Some(key),
                format!("Codex · {}", p["name"].as_str().unwrap_or(key)),
            ));
        }
    }
    for (backend, group) in providers {
        if let Some(key) = backend {
            let model = Model {
                provider: Provider::Codex,
                backend: Some(key.to_owned()),
                id: None,
            };
            if model.validate().is_err() {
                continue;
            }
            rows.push(OptionRow {
                model,
                title: "Default".into(),
                efforts: vec![],
                is_default: false,
                group: group.clone(),
            });
        }
        let mut cursor = Value::Null;
        for _ in 0..20 {
            let mut params = json!({"limit":100,"includeHidden":false,"cursor":cursor});
            if let Some(backend) = backend {
                params["modelProvider"] = json!(backend);
            }
            let response = match rpc("model/list", params) {
                Ok(r) => r,
                Err(_) if backend.is_some() => break,
                Err(_) => return Err(()),
            };
            for item in response["data"].as_array().ok_or(())? {
                let Some(value) = item["model"].as_str() else {
                    continue;
                };
                let model = Model {
                    provider: Provider::Codex,
                    id: Some(value.into()),
                    backend: backend.map(String::from),
                };
                if item["hidden"] == true
                    || model.validate().is_err()
                    || rows.iter().any(|row| row.model == model)
                {
                    continue;
                }
                rows.push(OptionRow {
                    model,
                    is_default: item["isDefault"] == true,
                    efforts: item["supportedReasoningEfforts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| e["reasoningEffort"].as_str())
                        .filter(|e| !e.is_empty() && e.len() <= 32 && !e.contains(char::is_control))
                        .take(12)
                        .map(String::from)
                        .collect(),
                    title: item["displayName"].as_str().unwrap_or(value).into(),
                    group: group.clone(),
                });
            }
            let Some(next) = response["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                break;
            };
            cursor = json!(next);
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::{Provider, catalog, discover};
    use serde_json::{Value, json};
    #[test]
    fn catalog_keeps_custom_backends_and_follows_pages_without_hidden_models() {
        let replies=[
            json!({"id":1,"result":{}}),
            json!({"id":2,"result":{"defaultProviderId":"openai","data":[{"id":"openai"},{"id":"local","name":"Studio"}]}}),
            json!({"method":"status"}),
            json!({"id":3,"result":{"data":[{"model":"one"},{"model":"hidden","hidden":true}],"nextCursor":"next"}}),
            json!({"id":4,"result":{"data":[{"model":"two","displayName":"Second","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"high"}]},{"model":"one"}]}}),
            json!({"id":5,"result":{"data":[{"model":"one"}]}})
        ].map(|msg|format!("{msg}\n")).concat();
        let mut sent = Vec::new();
        let rows = discover(&mut sent, replies.as_bytes()).unwrap();
        let calls = String::from_utf8(sent)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(calls[1]["method"], "initialized");
        assert_eq!(calls[4]["params"]["cursor"], "next");
        assert_eq!(calls[5]["params"]["modelProvider"], "local");
        assert!(
            rows.iter()
                .any(|r| r.title == "Second" && r.is_default && r.efforts == ["high"])
        );
        assert!(!rows.iter().any(|r| r.model.id.as_deref() == Some("hidden")));
        let ones = rows
            .iter()
            .filter(|r| r.model.id.as_deref() == Some("one"))
            .collect::<Vec<_>>();
        assert_eq!(ones.len(), 2);
        assert_ne!(ones[0].model.backend, ones[1].model.backend);
    }

    #[test]
    #[ignore = "queries installed Codex model metadata without submitting a prompt"]
    fn installed_codex_lists_visible_models() {
        let rows = catalog().unwrap();
        let count = rows
            .iter()
            .filter(|r| r.model.provider == Provider::Codex && r.model.id.is_some())
            .count();
        assert!(count > 0);
        println!("Discovered {count} Codex models.");
    }
}
