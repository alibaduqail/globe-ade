use super::{
    INVALID, Result, Target, endpoint,
    wire::{NETWORK, client},
};
use serde_json::Value;
use std::path::Path;
use ureq::{Agent, Body, http::Response};
use url::Url;

pub(super) const METADATA: &str = "The server didn’t advertise a compatible OAuth sign-in.";
pub(super) const SIZE: u64 = 256 * 1024;

pub struct Approval {
    pub(super) target: Target,
    pub(super) issuer: Url,
    scopes: String,
}

pub(super) struct Endpoints {
    pub authorize: Url,
    pub token: Url,
    pub register: Option<Url>,
    pub methods: Vec<String>,
}

pub(super) fn same_origin(issuer: &Url, text: &str) -> Result<Url> {
    let url = endpoint(text)?;
    if url.origin() != issuer.origin() {
        return Err(METADATA.into());
    }
    Ok(url)
}

fn challenge<'a>(value: &'a str, key: &str) -> Option<&'a str> {
    let (scheme, fields) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    fields.split(',').find_map(|entry| {
        let (name, value) = entry.trim().split_once('=')?;
        let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
        (name.trim() == key && !value.contains(['"', '\\'])).then_some(value)
    })
}

pub(super) fn json(mut response: Response<Body>) -> Result<Value> {
    if !response.status().is_success() {
        return Err(METADATA.into());
    }
    response
        .body_mut()
        .with_config()
        .limit(SIZE)
        .read_json()
        .map_err(|_| METADATA.into())
}

fn metadata(agent: &Agent, urls: &[Url]) -> Result<Value> {
    for url in urls {
        let reply = agent
            .get(url.as_str())
            .header("Accept", "application/json")
            .call()
            .map_err(|_| NETWORK)?;
        match reply.status().as_u16() {
            404 | 405 => continue,
            _ => return json(reply),
        }
    }
    Err(METADATA.into())
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

pub(super) fn issuer_metadata(issuer: &Url) -> Vec<Url> {
    let suffix = issuer.path().trim_end_matches('/');
    let mut paths = vec![
        format!("/.well-known/oauth-authorization-server{suffix}"),
        format!("/.well-known/openid-configuration{suffix}"),
    ];
    if !suffix.is_empty() {
        paths.push(format!("{suffix}/.well-known/openid-configuration"));
    }
    paths
        .into_iter()
        .map(|path| {
            // Joining a URL with a path starting in // would replace the approved host.
            let mut url = issuer.clone();
            url.set_path(&path);
            url
        })
        .collect()
}

/// The owner sees the requested issuer and scopes before a request reaches the issuer.
pub fn discover(root: &Path, project: &str, name: &str) -> Result<Approval> {
    if !cfg!(any(target_os = "macos", test, feature = "test-support")) {
        return Err("Project OAuth requires macOS Keychain.".into());
    }
    let target = Target::select(root, project, name)?;
    let resource = endpoint(&target.url)?;
    let agent = client(&target.url)?;
    let reply = agent
        .get(&target.url)
        .header("Accept", "text/event-stream")
        .call()
        .map_err(|_| NETWORK)?;
    let www = reply
        .headers()
        .get("www-authenticate")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    let mut candidates = vec![];
    if let Some(uri) = challenge(www, "resource_metadata") {
        candidates.push(same_origin(&resource, uri)?);
    } else {
        let prefix = "/.well-known/oauth-protected-resource";
        if resource.path() != "/" {
            candidates.push(
                resource
                    .join(&format!("{prefix}{}", resource.path()))
                    .map_err(|_| INVALID)?,
            );
        }
        candidates.push(resource.join(prefix).map_err(|_| INVALID)?);
    }
    let doc = metadata(&agent, &candidates)?;
    let advertised = endpoint(doc["resource"].as_str().ok_or(METADATA)?)?;
    if advertised != resource {
        return Err(METADATA.into());
    }
    let issuer = endpoint(doc["authorization_servers"][0].as_str().ok_or(METADATA)?)?;
    if resource.scheme() == "https" && issuer.scheme() != "https" {
        return Err(INVALID.into());
    }
    let scopes = challenge(www, "scope")
        .map(str::to_owned)
        .unwrap_or_else(|| strings(&doc["scopes_supported"]).join(" "));
    if scopes.len() > 1024
        || !scopes
            .bytes()
            .all(|b| (b' '..=b'~').contains(&b) && !matches!(b, b'"' | b'\\'))
    {
        return Err(METADATA.into());
    }
    Ok(Approval {
        target,
        issuer,
        scopes,
    })
}

impl Approval {
    pub fn resource(&self) -> &str {
        &self.target.url
    }
    pub fn issuer(&self) -> &str {
        self.issuer.as_str()
    }
    pub fn scopes(&self) -> &str {
        &self.scopes
    }

    pub(super) fn endpoints(&self, agent: &Agent) -> Result<Endpoints> {
        let doc = metadata(agent, &issuer_metadata(&self.issuer))?;
        if endpoint(doc["issuer"].as_str().ok_or(METADATA)?)? != self.issuer
            || !strings(&doc["code_challenge_methods_supported"])
                .iter()
                .any(|s| s == "S256")
        {
            return Err(METADATA.into());
        }
        let check = |value: &str| same_origin(&self.issuer, value);
        Ok(Endpoints {
            authorize: check(doc["authorization_endpoint"].as_str().ok_or(METADATA)?)?,
            token: check(doc["token_endpoint"].as_str().ok_or(METADATA)?)?,
            register: doc["registration_endpoint"]
                .as_str()
                .map(check)
                .transpose()?,
            methods: strings(&doc["token_endpoint_auth_methods_supported"]),
        })
    }
}
