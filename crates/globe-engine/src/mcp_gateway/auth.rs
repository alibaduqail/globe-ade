use super::{
    Approval, Grant, Result, SIGN_IN, Target,
    discovery::{METADATA, SIZE, json, same_origin},
    endpoint,
    wire::{NETWORK, Request, client, incoming, reply},
};
use base64::{
    Engine as _,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    net::TcpListener,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use ureq::http::HeaderValue;
use url::{Url, form_urlencoded};
use uuid::Uuid;
use zeroize::Zeroizing;

const REGISTER: &str = "This server requires a registered OAuth client ID.";
const CALLBACK: &str = "Couldn’t receive authorization on this computer.";
pub(super) const CANCELLED: &str = "Sign-in was cancelled or timed out.";
const REFUSED: &str = "The authorization server declined the sign-in.";
const INVALID: &str = "The OAuth server did not return a usable credential.";
const PATH: &str = "/oauth/callback";

pub struct Pending {
    pub(super) target: Target,
    listener: TcpListener,
    url: Url,
    redirect: String,
    verifier: Zeroizing<String>,
    state: String,
    expires: Instant,
    credential: Grant,
}

impl Approval {
    /// Only called after the owner reviews the exact issuer and its requested access.
    pub fn authorize(self, mut id: String, secret: String) -> Result<Pending> {
        let secret = Zeroizing::new(secret);
        if id.len() > 4096
            || secret.len() > 4096
            || id.chars().chain(secret.chars()).any(char::is_control)
        {
            return Err(REGISTER.into());
        }
        if target_changed(&self.target) {
            return Err(super::STALE.into());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| CALLBACK)?;
        let redirect = format!(
            "http://{}{PATH}",
            listener.local_addr().map_err(|_| CALLBACK)?
        );
        let agent = client(self.issuer.as_str())?;
        let servers = self.endpoints(&agent)?;
        if id.is_empty() {
            if !secret.is_empty() {
                return Err(REGISTER.into());
            }
            let register = servers.register.ok_or(REGISTER)?;
            let response = agent
                .post(register.as_str())
                .send_json(json!({
                    "client_name":"Globe", "redirect_uris":[redirect],
                    "grant_types":["authorization_code","refresh_token"],
                    "response_types":["code"],"token_endpoint_auth_method":"none"
                }))
                .map_err(|_| NETWORK)?;
            let data = json(response).map_err(|_| REGISTER)?;
            id = data["client_id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
                .ok_or(REGISTER)?
                .into();
            if data["token_endpoint_auth_method"]
                .as_str()
                .is_some_and(|m| m != "none")
            {
                return Err(REGISTER.into());
            }
        }
        let supports =
            |style: &str| servers.methods.is_empty() || servers.methods.iter().any(|m| m == style);
        let basic_auth = !secret.is_empty() && supports("client_secret_basic");
        if !basic_auth
            && !supports(if secret.is_empty() {
                "none"
            } else {
                "client_secret_post"
            })
        {
            return Err(REGISTER.into());
        }
        let verifier = Zeroizing::new(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ));
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = Uuid::new_v4().simple().to_string();
        let mut url = servers.authorize;
        url.query_pairs_mut()
            .append_pair("client_id", &id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("response_type", "code")
            .append_pair("state", &state)
            .append_pair("resource", self.resource())
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if !self.scopes().is_empty() {
            url.query_pairs_mut().append_pair("scope", self.scopes());
        }
        let credential = Grant {
            resource: self.target.url.clone(),
            issuer: self.issuer.to_string(),
            token_endpoint: servers.token.to_string(),
            client_id: id,
            client_secret: secret.to_string(),
            basic_auth,
            access_token: String::new(),
            refresh_token: String::new(),
            expires_at: None,
        };
        Ok(Pending {
            target: self.target,
            listener,
            url,
            redirect,
            verifier,
            state,
            expires: Instant::now() + Duration::from_secs(300),
            credential,
        })
    }
}

fn target_changed(target: &Target) -> bool {
    !Target::select(&target.root, &target.project, &target.name)
        .is_ok_and(|now| now.url == target.url && now.enabled == target.enabled)
}

impl Pending {
    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    fn code(&self, request: &Request) -> Option<Result<String>> {
        if request.method != "GET" {
            return None;
        }
        let (path, query) = request.path.split_once('?')?;
        if path != PATH {
            return None;
        }
        let mut params = BTreeMap::new();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            if params.insert(key, value).is_some() {
                return None;
            }
        }
        if !bool::from(params.get("state")?.as_bytes().ct_eq(self.state.as_bytes())) {
            return None;
        }
        if params.get("iss").is_some_and(|v| {
            endpoint(v).ok().as_ref().map(Url::as_str) != Some(&self.credential.issuer)
        }) {
            return None;
        }
        if params.contains_key("error") {
            return Some(Err(REFUSED.into()));
        }
        let code = params.get("code")?;
        (!code.is_empty() && code.len() <= 8192 && !code.chars().any(char::is_control))
            .then(|| Ok(code.to_string()))
    }

    pub fn finish(mut self, cancelled: &AtomicBool) -> Result<()> {
        let active = || !cancelled.load(Ordering::Acquire) && Instant::now() < self.expires;
        while active() {
            let Some(mut stream) = incoming(&self.listener, Duration::from_millis(250))? else {
                continue;
            };
            let received = Request::read(&mut stream, 0)
                .ok()
                .and_then(|r| self.code(&r));
            let Some(code) = received else {
                reply(&mut stream, 400, "Invalid sign-in callback.");
                continue;
            };
            let result = code.and_then(|code| {
                if !active() || target_changed(&self.target) {
                    return Err(CANCELLED.into());
                }
                self.credential.exchange(&[
                    ("grant_type", "authorization_code"),
                    ("code", &code),
                    ("code_verifier", &self.verifier),
                    ("redirect_uri", &self.redirect),
                ])?;
                if !active() {
                    return Err(CANCELLED.into());
                }
                self.target.install(&self.credential, active)
            });
            if result.is_ok() {
                reply(&mut stream, 200, "Signed in. Return to Globe.")
            } else {
                reply(&mut stream, 400, "Sign-in did not finish. Return to Globe.")
            }
            return result;
        }
        Err(CANCELLED.into())
    }
}

impl Grant {
    pub(super) fn exchange(&mut self, pairs: &[(&str, &str)]) -> Result<()> {
        let token = same_origin(&endpoint(&self.issuer)?, &self.token_endpoint)?;
        let agent = client(token.as_str())?;
        let mut request = agent
            .post(token.as_str())
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json");
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.extend_pairs(pairs.iter().copied())
            .append_pair("resource", &self.resource);
        if self.basic_auth {
            let encode =
                |s: &str| form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
            let plain = Zeroizing::new(format!(
                "{}:{}",
                encode(&self.client_id),
                encode(&self.client_secret)
            ));
            let text = Zeroizing::new(format!(
                "Basic {}",
                BASE64_STANDARD.encode(plain.as_bytes())
            ));
            let mut value = HeaderValue::from_str(&text).map_err(|_| METADATA)?;
            value.set_sensitive(true);
            request = request.header("authorization", value);
        } else {
            form.append_pair("client_id", &self.client_id);
            if !self.client_secret.is_empty() {
                form.append_pair("client_secret", &self.client_secret);
            }
        }
        let body = Zeroizing::new(form.finish());
        let mut reply = request.send(body.as_bytes()).map_err(|_| NETWORK)?;
        let status = reply.status();
        let mut data: Value = reply
            .body_mut()
            .with_config()
            .limit(SIZE)
            .read_json()
            .map_err(|_| INVALID)?;
        if !status.is_success() {
            return Err(if data["error"] == "invalid_grant" {
                SIGN_IN
            } else {
                REFUSED
            }
            .into());
        }
        if !data["token_type"]
            .as_str()
            .is_some_and(|t| t.eq_ignore_ascii_case("bearer"))
        {
            return Err(INVALID.into());
        }
        let token = |v: Value| match v {
            Value::String(value)
                if !value.is_empty()
                    && value.len() <= 16 * 1024
                    && value.bytes().all(|c| c.is_ascii_graphic()) =>
            {
                Ok(value)
            }
            _ => Err(INVALID),
        };
        self.access_token = token(data["access_token"].take())?;
        if data.get("refresh_token").is_some() {
            self.refresh_token = token(data["refresh_token"].take())?;
        }
        self.expires_at = if let Some(value) = data.get("expires_in") {
            let seconds = value.as_i64().filter(|&n| n > 0).ok_or(INVALID)?;
            Some(
                jiff::Timestamp::now()
                    .as_second()
                    .checked_add(seconds)
                    .ok_or(INVALID)?,
            )
        } else {
            None
        };
        Ok(())
    }
}
