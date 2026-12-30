use url::Url;

pub(in crate::shell) struct Incoming {
    pub(super) address: String,
    pub(super) pull: Option<(String, u64)>,
}

impl Incoming {
    pub(super) fn read(value: &str) -> Option<Self> {
        Some(Self {
            address: address(value)?,
            pull: crate::shell::prompt_links::github_pull(value),
        })
    }
}

pub(super) fn address(value: &str) -> Option<String> {
    if value.len() > 8192
        || value.contains('\\')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
        || (cfg!(target_os = "linux") && value.chars().any(globe_core::readable::hidden))
        || crate::shell::prompt_links::recognizes(value)
    {
        return None;
    }
    let (scheme, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    let url = Url::parse(value).ok()?;
    if !scheme.eq_ignore_ascii_case(url.scheme())
        || url.as_str().len() > 8192
        || url.password().is_some()
        || !url.username().is_empty()
    {
        return None;
    }
    match url.scheme() {
        "http" | "https"
            if !authority.is_empty() && url.host().is_some() && url.port() != Some(0) => {}
        #[cfg(target_os = "macos")]
        "file"
            if url.host().is_none()
                && (authority.is_empty() || authority.eq_ignore_ascii_case("localhost"))
                && url.query().is_none()
                && url.fragment().is_none()
                && !url.path().ends_with('/') =>
        {
            // The URL parser collapses extra leading slashes in file URLs.
            let raw = rest[authority.len()..].to_ascii_lowercase();
            if raw.starts_with("//") || raw.contains("%2f") || raw.contains("%5c") {
                return None;
            }
            let path = url.to_file_path().ok()?;
            let extension = path.extension()?.to_str()?.to_ascii_lowercase();
            if path.to_str()?.chars().any(char::is_control)
                || !matches!(extension.as_str(), "html" | "htm" | "xhtml" | "xhtm")
            {
                return None;
            }
        }
        _ => return None,
    }
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::{Incoming, address};

    #[test]
    fn web_links_never_consume_drafts_and_only_identify_unambiguous_github_pulls() {
        assert!(Incoming::read("https://app.t3.codes/new?prompt=private").is_none());
        let page = Incoming::read("https://github.com/Atlas/Docs/pull/17/files#diff").unwrap();
        assert_eq!(page.pull, Some(("Atlas/Docs".into(), 17)));
        for url in [
            "http://github.com/Atlas/Docs/pull/17",
            "https://github.com.example.org/Atlas/Docs/pull/17",
            "https://github.com:9000/Atlas/Docs/pull/17",
            "https://github.com/Atlas/Docs/issues/17",
            "https://github.com/Atlas/Docs/pull/0",
            "https://github.com/Bad/../Atlas/Docs/pull/17",
            "https://github.com/Bad/%2e%2e/Atlas/Docs/pull/17",
            "https://example.org/?target=https://github.com/Atlas/Docs/pull/17",
            #[cfg(target_os = "macos")]
            "file:///tmp/a.html",
        ] {
            assert!(Incoming::read(url).unwrap().pull.is_none(), "{url}");
        }
    }

    #[test]
    fn only_explicit_web_urls_and_local_html_are_desktop_destinations() {
        for input in [
            "https://example.org/notes?a=b#section",
            "http://[::1]:8000/",
        ] {
            assert!(address(input).is_some(), "{input}");
        }
        for input in [
            "file:///tmp/a%20b.html",
            "file://localhost/notes.HTM",
            "file:///tmp/Page.XHTML",
            "file:///tmp/notes.xhtm",
        ] {
            assert_eq!(
                address(input).is_some(),
                cfg!(target_os = "macos"),
                "{input}"
            );
        }
        for input in [
            "junk",
            "https:example.org",
            "https:///example.org",
            "file:/tmp/report.html",
            "file:////server/name.html",
            "file://host/notes.html",
            "file://localhost//server/share.html",
            "file://C:/secret.html",
            "http://user:token@host",
            "https://@foo",
            "http://foo:0/",
            "https:foo://bar",
            "file:///tmp/site.html?extra",
            "file:///tmp/site.html#heading",
            "file:///tmp/data.txt",
            "file:///tmp/secret%00.html",
            "file:///tmp/a%0d.html",
            "file:///foo%2fsecret.html",
            "file:///tmp/folder.html/",
            "javascript:alert(1)",
            "globe://new?prompt=Hi",
            "https://foo\\@evil",
            "http://foo/\nbar",
        ] {
            assert!(address(input).is_none(), "{input}");
        }
        #[cfg(target_os = "macos")]
        assert_eq!(
            address("file://localhost/notes.HTM").as_deref(),
            Some("file:///notes.HTM")
        );
        assert!(address(&format!("https://example.org/{}", "a".repeat(8192))).is_none());
    }
}
