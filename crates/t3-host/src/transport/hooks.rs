use super::{Error, Reply, Request, Response, Shared, Stream};
use globe_engine::engine::cli::workflows::{WEBHOOK_BODY_LIMIT, WebhookError, WebhookRequest};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const PREFIX: &str = "/api/hooks/";

pub(super) fn matches(path: &str) -> bool {
    path.strip_prefix(PREFIX)
        .is_some_and(|path| path.starts_with("wf-"))
}

fn reply(status: &'static str, value: Value, headers: &str) -> Response {
    Response::Http(Reply {
        status,
        body: value.to_string(),
        content_type: "application/json",
        headers: headers.into(),
    })
}

impl Request<'_> {
    pub(super) async fn webhook(
        &self,
        shared: &Shared,
        socket: &mut Stream,
        rest: &[u8],
    ) -> Result<Response, Error> {
        if !matches!(self.method, "POST" | "GET" | "PUT" | "PATCH") {
            return Ok(reply(
                "405 Method Not Allowed",
                json!({"error":"method_not_allowed"}),
                "Allow: GET, POST, PUT, PATCH\r\n",
            ));
        }
        // Webhook paths are bearer credentials for server-to-server requests.
        // Browser sessions, environment grants and proxy assertions never authorize a delivery.
        if self.origin.is_some()
            || self.one("cookie")?.is_some()
            || self.one("authorization")?.is_some()
            || self.one("sec-fetch-mode")?.is_some()
            || self.one("referer")?.is_some()
        {
            return Err(Error::Forbidden);
        }
        if self.one("content-encoding")?.is_some() {
            return Err(Error::Bad);
        }
        let length = self
            .one("content-length")?
            .unwrap_or("0")
            .parse::<usize>()
            .map_err(|_| Error::Bad)?;
        if length > WEBHOOK_BODY_LIMIT {
            return Ok(reply(
                "413 Content Too Large",
                json!({"error":"body_too_large"}),
                "",
            ));
        }
        let body = Self::read_body(socket, rest, length).await?;
        let (path, query) = self.path.split_once('?').unwrap_or((self.path, ""));
        let (id, token) = path
            .strip_prefix(PREFIX)
            .and_then(|s| s.split_once('/'))
            .ok_or(Error::Missing)?;
        let missing = || reply("404 Not Found", json!({"error":"hook_not_found"}), "");
        if !shared.access.operate || token.len() != 64 || shared.space().is_none() {
            return Ok(missing());
        }
        let mut headers = BTreeMap::new();
        for header in self.headers {
            let name = header.name.to_ascii_lowercase();
            if WebhookRequest::allowed_header(&name) || WebhookRequest::key_header(&name) {
                let value = std::str::from_utf8(header.value).map_err(|_| Error::Bad)?;
                if headers.insert(name, value.to_owned()).is_some() {
                    return Err(Error::Bad);
                }
            }
        }
        let request = WebhookRequest {
            method: self.method.to_owned(),
            query: query.to_owned(),
            headers,
            body: String::from_utf8(body).map_err(|_| Error::Bad)?,
        };
        Ok(
            match shared
                .engine
                .deliver_webhook(&shared.project, id, token, request)
            {
                Ok(id) => reply("202 Accepted", json!({"runId":id}), ""),
                Err(WebhookError::Missing) => missing(),
                Err(WebhookError::Disabled) => {
                    reply("403 Forbidden", json!({"error":"blocked_by_policy"}), "")
                }
                Err(WebhookError::Invalid) => {
                    reply("400 Bad Request", json!({"error":"invalid_request"}), "")
                }
                Err(WebhookError::RateLimited) => reply(
                    "429 Too Many Requests",
                    json!({"error":"rate_limited"}),
                    "Retry-After: 60\r\n",
                ),
                Err(WebhookError::Unavailable) => reply(
                    "503 Service Unavailable",
                    json!({"error":"unavailable"}),
                    "Retry-After: 30\r\n",
                ),
            },
        )
    }
}
