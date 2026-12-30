use super::{Generator, Provider, Request, Result, Value};
use globe_core::login_shell;
use std::time::Duration;
use ureq::{Agent, http::HeaderValue};
use zeroize::Zeroizing;

const FAILED: &str =
    "Couldn’t reach the text generator. Check the URL, TLS certificate and connection.";
const AUTH: &str = "Check the API key environment variable and this model’s access.";

fn key(generator: &Generator) -> Result<Option<Zeroizing<String>>> {
    let name = &generator.key_env;
    if name.is_empty() {
        return Ok(None);
    }
    let value = std::env::var(name)
        .ok()
        .or_else(|| {
            login_shell::variables()?
                .iter()
                .find(|(k, _)| k.to_str() == Some(name))?
                .1
                .to_str()
                .map(str::to_owned)
        })
        .filter(|s| !s.is_empty() && s.len() <= 16_384 && s.bytes().all(|c| c.is_ascii_graphic()))
        .ok_or(AUTH)?;
    Ok(Some(Zeroizing::new(value)))
}

pub(super) fn send(generator: &Generator, request: Request) -> Result<Value> {
    let key = key(generator)?;
    let mut config = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(25)));
    if request.url.starts_with("https:") {
        config = config.tls_config(crate::http::native_tls().ok_or(FAILED)?);
    }
    let agent: Agent = config.build().into();
    let mut headers = Vec::new();
    if let Some(key) = key.as_ref() {
        let (field, mut value) = if generator.provider == Provider::Anthropic {
            headers.push(("anthropic-version", HeaderValue::from_static("2023-06-01")));
            ("x-api-key", HeaderValue::from_str(key).map_err(|_| AUTH)?)
        } else {
            let auth = Zeroizing::new(format!("Bearer {}", key.as_str()));
            (
                "authorization",
                HeaderValue::from_str(&auth).map_err(|_| AUTH)?,
            )
        };
        value.set_sensitive(true);
        headers.push((field, value));
    }
    let mut reply = if let Some(body) = request.body {
        let mut post = agent.post(&request.url);
        for (k, v) in headers {
            post = post.header(k, v);
        }
        post.send_json(body)
    } else {
        let mut get = agent.get(&request.url);
        for (k, v) in headers {
            get = get.header(k, v);
        }
        get.call()
    }
    .map_err(|_| FAILED)?;
    if !reply.status().is_success() {
        return Err(match reply.status().as_u16() {
            401 | 403 => AUTH,
            404 => "Check the model ID and API base URL.",
            429 => "The provider’s usage limit was reached. Try again later.",
            _ => "The provider declined the request. Check the model and API URL.",
        });
    }
    let response: Value = reply
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_json()
        .map_err(|_| "The generator returned an unreadable response.")?;
    if key.is_some_and(|secret| response.to_string().contains(secret.as_str())) {
        return Err("The provider returned a credential. Discarded the response.");
    }
    Ok(response)
}
