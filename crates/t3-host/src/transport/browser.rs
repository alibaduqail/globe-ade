use super::{Error, Reply, Request, Response, Stream};
use crate::{
    Shared,
    auth::{Method, Session, Store},
};
use serde_json::json;

pub(super) const PAIR: &str = "/api/auth/browser-session";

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
        let secure = if shared.public_origin.is_some() {
            "; Secure"
        } else {
            ""
        };
        let headers = format!(
            "Set-Cookie: {}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{secure}\r\n",
            shared.cookie_name(),
            issued.token,
            lifetime.as_secs()
        );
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
