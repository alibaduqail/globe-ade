use super::{Error, Reply, Request, Response, Stream};
use crate::{
    Shared,
    auth::{Method, Session, Store},
};
use serde_json::json;

pub(super) const PAIR: &str = "/api/auth/browser-session";
pub(super) const LOGOUT: &str = "/api/auth/browser-logout";
pub(super) const FRAME: &str = "/api/mcp-apps/frame/";

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Logout {
    session_id: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Pairing {
    credential: String,
}

impl Request<'_> {
    fn same_origin_browser(&self, shared: &Shared) -> Result<bool, Error> {
        if shared.web.is_none() || self.one("authorization")?.is_some() || self.browser().is_some()
        {
            return Ok(false);
        }
        let site = self.one("sec-fetch-site")?;
        if site.is_some_and(|site| site != "same-origin") {
            return Err(Error::Forbidden);
        }
        // Same-origin GET fetches normally omit Origin. POST and WebSocket upgrades
        // must always carry the exact Origin validated against Host at parse time.
        Ok(self.same_site
            || (self.method == "GET" && self.path.starts_with("/api/") && site.is_some()))
    }

    fn browser_cookie(&self, shared: &Shared, auth: &Store) -> Result<Option<Session>, Error> {
        let Some(header) = self.one("cookie")? else {
            return Ok(None);
        };
        let name = shared.cookie_name();
        let mut cookies = header.split(';').filter_map(|field| {
            let (key, value) = field.trim().split_once('=')?;
            (key == name).then_some(value)
        });
        let token = cookies.next();
        if cookies.next().is_some() {
            return Err(Error::Bad);
        }
        Ok(token.and_then(|token| auth.authenticate_browser(token)))
    }

    pub(super) fn client_session(
        &self,
        shared: &Shared,
        auth: &Store,
    ) -> Result<Option<Session>, Error> {
        if self.same_origin_browser(shared)? {
            self.browser_cookie(shared, auth)
        } else {
            self.bearer(auth).map(Some)
        }
    }

    pub(super) async fn app_frame(&self, shared: &Shared, auth: &Store) -> Result<Response, Error> {
        // Resource HTML runs with an opaque origin. A top-level navigation,
        // cross-site embed, bearer request or copied URL cannot open it.
        if !self.same_origin_browser(shared)?
            || self.one("sec-fetch-dest")? != Some("iframe")
            || self.one("sec-fetch-site")? != Some("same-origin")
        {
            return Err(Error::Forbidden);
        }
        let session = self.browser_cookie(shared, auth)?.ok_or(Error::Forbidden)?;
        let id = self
            .path
            .strip_prefix(FRAME)
            .and_then(|s| uuid::Uuid::try_parse(s).ok())
            .ok_or(Error::Missing)?;
        let mut scope = shared.for_session(session);
        scope.apps = auth.apps(session);
        let body = crate::apps::frame(scope, id)
            .await
            .map_err(|_| Error::Missing)?;
        if self
            .browser_cookie(shared, auth)?
            .is_none_or(|now| now.id != session.id)
        {
            return Err(Error::Forbidden);
        }
        // Some browser engines expose peer connections outside connect-src.
        // Install the same restrictions as the phone before any app script.
        let prelude = concat!(
            "<!doctype html><meta charset=utf-8><script>",
            "for(const name of ['RTCPeerConnection','webkitRTCPeerConnection','RTCDataChannel','WebTransport']){",
            "try{Object.defineProperty(window,name,{value:undefined,writable:false,configurable:false})}catch{}}",
            "</script>"
        );
        let headers = concat!(
            "X-DNS-Prefetch-Control: off\r\n",
            "Content-Security-Policy: sandbox allow-scripts; frame-ancestors 'self'; default-src 'none'; ",
            "script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; ",
            "connect-src 'none'; base-uri 'none'; form-action 'none'; object-src 'none'; frame-src 'none'; worker-src 'none'\r\n",
            "Permissions-Policy: camera=(), microphone=(), geolocation=(), clipboard-read=(), clipboard-write=(), payment=(), usb=()\r\n",
            "Cross-Origin-Resource-Policy: same-origin\r\n"
        );
        Ok(Response::Http(Reply {
            status: "200 OK",
            content_type: "text/html; charset=utf-8",
            headers: headers.into(),
            body: format!("{prelude}{body}"),
        }))
    }

    pub(super) async fn logout_browser(
        &self,
        shared: &Shared,
        auth: &Store,
        socket: &mut Stream,
        rest: &[u8],
    ) -> Result<Response, Error> {
        if !self.same_origin_browser(shared)? {
            return Err(Error::Forbidden);
        }
        let body = self
            .read_entity("application/json", 256, socket, rest)
            .await?;
        let logout: Logout = serde_json::from_slice(&body).map_err(|_| Error::Bad)?;
        // Another tab can have replaced the cookie since this page connected.
        // A stale page must neither revoke nor clear the replacement session.
        let session = self
            .browser_cookie(shared, auth)?
            .ok_or(Error::Unauthorized("invalid_credential"))?;
        if session.id.to_string() != logout.session_id {
            return Err(Error::Forbidden);
        }
        if !auth
            .revoke(crate::CredentialKind::Session, &logout.session_id)
            .map_err(|_| Error::Busy)?
        {
            return Err(Error::Unauthorized("invalid_credential"));
        }
        Ok(Response::Http(Reply {
            status: "200 OK",
            content_type: "application/json",
            headers: cookie(shared, "", 0),
            body: json!({"authenticated":false}).to_string(),
        }))
    }

    pub(super) async fn pair_browser(
        &self,
        shared: &Shared,
        auth: &Store,
        socket: &mut Stream,
        rest: &[u8],
    ) -> Result<Response, Error> {
        if !self.same_origin_browser(shared)? {
            return Err(Error::Forbidden);
        }
        let body = self
            .read_entity("application/json", 4096, socket, rest)
            .await?;
        let pair: Pairing = serde_json::from_slice(&body).map_err(|_| Error::Bad)?;
        let previous = self.browser_cookie(shared, auth)?;
        let (issued, lifetime) = auth.exchange_browser(&pair.credential, previous)?;
        let headers = cookie(shared, &issued.token, lifetime.as_secs());
        let mut body = issued.credential.access.grants(Method::Browser);
        body["expiresAt"] = json!(issued.credential.expires_at);
        Ok(Response::Http(Reply {
            status: "200 OK",
            content_type: "application/json",
            headers,
            body: body.to_string(),
        }))
    }
}

fn cookie(shared: &Shared, value: &str, seconds: u64) -> String {
    let secure = if shared.public_origin.is_some() {
        "; Secure"
    } else {
        ""
    };
    format!(
        "Set-Cookie: {}={value}; Path=/; Max-Age={seconds}; HttpOnly; SameSite=Strict{secure}\r\n",
        shared.cookie_name(),
    )
}
