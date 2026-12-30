use super::{Error, Response};
use crate::auth::{ACCESS_TYPE, Store};
use std::collections::HashMap;

const GRANT: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const BOOTSTRAP: &str = "urn:t3:params:oauth:token-type:environment-bootstrap";

pub(super) fn decode(encoded: &str) -> Result<String, Error> {
    decode_component(encoded, true)
}

pub(super) fn decode_component(encoded: &str, form: bool) -> Result<String, Error> {
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'+' if form => b' ',
            b'%' => {
                let mut hex = || {
                    bytes
                        .next()
                        .and_then(|b| char::from(b).to_digit(16))
                        .ok_or(Error::Bad)
                };
                (hex()? * 16 + hex()?) as u8
            }
            other => other,
        });
    }
    let value = String::from_utf8(decoded).map_err(|_| Error::Bad)?;
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(Error::Bad);
    }
    Ok(value)
}

pub(super) fn exchange(store: &Store, body: &[u8]) -> Result<Response, Error> {
    let mut form = HashMap::new();
    for pair in std::str::from_utf8(body)
        .map_err(|_| Error::Bad)?
        .split('&')
    {
        let (field, value) = pair.split_once('=').ok_or(Error::Bad)?;
        if !matches!(
            field,
            "grant_type"
                | "subject_token_type"
                | "requested_token_type"
                | "subject_token"
                | "scope"
                | "client_label"
                | "client_device_type"
                | "client_os"
        ) || form.insert(field, decode(value)?).is_some()
        {
            return Err(Error::Bad);
        }
    }
    let get = |name: &str| form.get(name).map(String::as_str);
    if get("grant_type") != Some(GRANT)
        || get("subject_token_type") != Some(BOOTSTRAP)
        || get("requested_token_type") != Some(ACCESS_TYPE)
    {
        return Err(Error::Bad);
    }
    Ok(Response::Json(store.exchange(
        get("subject_token").ok_or(Error::Bad)?,
        get("scope"),
    )?))
}
