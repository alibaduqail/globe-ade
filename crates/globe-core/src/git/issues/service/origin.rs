//! The address of a tracker on the user's own server. Only the person at this computer types
//! one into the Tracker form. A repository's remote, a server's answer and a pasted link never
//! supply it, so a token is sent only where they said.
use super::{decode, encode};

const FORM: &str = "Enter the server's HTTPS address, such as https://jira.example.com.";
const PLAIN: &str = "Globe sends a server token only over HTTPS. Enter an https:// address.";
const CLOUD: &str = "This is a cloud service. Choose it above instead.";

/// The cloud services take other requests and other tokens. A server token never goes there.
const SERVICES: [&str; 5] = [
    "atlassian.net",
    "atlassian.com",
    "bitbucket.org",
    "dev.azure.com",
    "visualstudio.com",
];

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Origin {
    /// The host in lowercase, with the port unless it is 443.
    authority: String,
    /// Such as Jira's context path or an Azure DevOps collection, decoded.
    path: Vec<String>,
}

impl Origin {
    /// Reads what the user typed, and writes it the same way every time.
    pub(super) fn typed(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() || text.len() > 300 || text.chars().any(char::is_control) {
            return Err(FORM.into());
        }
        let address = match text.split_once("://") {
            Some((scheme, _)) if !scheme.eq_ignore_ascii_case("https") => {
                return Err(PLAIN.into());
            }
            Some(_) => text.to_owned(),
            None => format!("https://{text}"),
        };
        let url = url::Url::parse(&address).map_err(|_| FORM)?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(FORM.into());
        }
        let host = match url.host().ok_or(FORM)? {
            url::Host::Domain(name) => {
                let plain = !name.starts_with(['.', '-'])
                    && !name.ends_with(['.', '-'])
                    && !name.contains("..")
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b));
                if !plain {
                    return Err(FORM.into());
                }
                let cloud = SERVICES
                    .iter()
                    .any(|service| name == *service || name.ends_with(&format!(".{service}")));
                if cloud {
                    return Err(CLOUD.into());
                }
                name.to_owned()
            }
            url::Host::Ipv4(ip) => ip.to_string(),
            url::Host::Ipv6(ip) => format!("[{ip}]"),
        };
        let authority = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        };
        let mut path = url
            .path_segments()
            .ok_or(FORM)?
            .map(decode)
            .collect::<Option<Vec<_>>>()
            .ok_or(FORM)?;
        if path.last().is_some_and(String::is_empty) {
            path.pop();
        }
        let segment = |s: &String| {
            !matches!(s.as_str(), "" | "." | "..")
                && s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~ ".contains(&b))
        };
        if path.len() > 8 || !path.iter().all(segment) {
            return Err(FORM.into());
        }
        Ok(Self { authority, path })
    }

    /// How a connection saves it, such as `jira.example.com:8443/jira`.
    pub(super) fn site(&self) -> String {
        let mut site = self.authority.clone();
        for segment in &self.path {
            site.push('/');
            site.push_str(segment);
        }
        site
    }

    /// Every request and web address of the connection starts here.
    pub(super) fn base(&self) -> String {
        let mut base = format!("https://{}", self.authority);
        for segment in &self.path {
            base.push('/');
            base.push_str(&encode(segment));
        }
        base
    }
}
