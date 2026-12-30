//! Shared with T3's prompt-link grammar. A link describes an unsent draft.
//! Other query parameters never become commands, permissions or workspace choices.
use super::repository::{Pull, Repository};
use url::Url;

const INVALID: &str = "Use a prompt link from app.t3.codes, T3 Code or Globe.";
const EMPTY: &str = "This link has no prompt.";

pub(super) struct Prompt {
    pub text: String,
    pub hidden: usize,
}

// Keep this set in sync with packages/shared/src/promptLinks.ts.
fn invisible(c: char) -> bool {
    matches!(c as u32,
        0..=8 | 11..=12 | 14..=31 | 0x7f..=0x9f | 0xad | 0x34f | 0x61c |
        0x115f | 0x1160 | 0x17b4 | 0x17b5 | 0x180b..=0x180f |
        0x200b | 0x200c | 0x200e | 0x200f | 0x202a..=0x202e |
        0x2060..=0x206f | 0x3164 | 0xfe00..=0xfe0d | 0xfeff | 0xffa0 |
        0xfff0..=0xfffb | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0000..=0xe0fff)
}

fn emoji(c: char) -> bool {
    matches!(c as u32, 0x1f000..=0x1faff | 0x2190..=0x2bff | 0xfe0f)
}

impl Prompt {
    fn read(raw: &str) -> Result<Option<Self>, &'static str> {
        // JavaScript measures the limit in UTF-16 code units.
        if raw.encode_utf16().count() > 8_000 {
            return Err("Prompt links can contain up to 8,000 characters.");
        }
        let normalized = raw
            .replace("\r\n", "\n")
            .replace(['\r', '\u{2028}', '\u{2029}'], "\n");
        let mut hidden = 0;
        let mut visible = normalized
            .chars()
            .filter(|&c| {
                if invisible(c) {
                    hidden += 1;
                    return false;
                }
                true
            })
            .peekable();
        let mut stripped = 0;
        let mut last = None;
        let mut text = String::new();
        while let Some(c) = visible.next() {
            if c == '\u{200d}'
                && !(last.is_some_and(emoji) && visible.peek().copied().is_some_and(emoji))
            {
                stripped += 1;
            } else {
                text.push(c);
            }
            last = Some(c);
        }
        hidden += stripped;
        let text = text.trim_end();
        if text.is_empty() {
            return if hidden > 0 {
                Err("The prompt contained only hidden characters. Globe didn’t open it.")
            } else {
                Ok(None)
            };
        }
        let body = text.trim_start();
        let command = body
            .split_whitespace()
            .next()
            .and_then(|word| word.strip_prefix('/'))
            .is_some_and(|word| !word.is_empty() && !word.contains('/'));
        let text = if body.contains('\n') && !command {
            let leading = &text[..text.len() - body.len()];
            &text[leading.rfind('\n').map_or(0, |n| n + 1)..]
        } else {
            body
        };
        Ok(Some(Self {
            text: text.to_owned(),
            hidden,
        }))
    }
}

fn param(url: &Url, name: &str) -> Result<Option<String>, &'static str> {
    let mut values = url.query_pairs().filter(|(key, _)| key == name);
    let first = values.next().map(|(_, value)| value.into_owned());
    if values.next().is_some() {
        return Err("This link contains conflicting parameters.");
    }
    Ok(first)
}

pub(super) struct Hint {
    pub provider: String,
    pub model: Option<String>,
}

impl Hint {
    fn read(url: &Url) -> Result<Option<Self>, &'static str> {
        let value = |key| {
            let Some(raw) = param(url, key)? else {
                return Ok(None);
            };
            if raw.len() > 256
                || raw.chars().any(|c| {
                    invisible(c)
                        || c.is_control()
                        || matches!(c, '\u{200d}' | '\u{2028}' | '\u{2029}')
                })
            {
                return Err("This link has an unreadable model or provider.");
            }
            let value = raw.trim();
            Ok((!value.is_empty()).then(|| value.to_owned()))
        };
        let provider = value("provider")?.unwrap_or_default().to_ascii_lowercase();
        let model = value("model")?;
        Ok((!provider.is_empty() || model.is_some()).then_some(Self { provider, model }))
    }
}

pub(super) enum Link {
    Local(LocalThread),
    New {
        prompt: Prompt,
        repo: Option<Repository>,
        hint: Option<Hint>,
    },
    Pull {
        pull: Pull,
        prompt: Option<Prompt>,
    },
    Thread {
        environment: String,
        thread: String,
        prompt: Option<Prompt>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalThread {
    pub project: String,
    pub thread: String,
    pub turn: Option<usize>,
}

impl LocalThread {
    pub(crate) fn parse(address: &str) -> Option<Self> {
        let (project, target) = address.strip_prefix("globe://threads/")?.split_once('/')?;
        let (thread, turn) = match target.split_once("?turn=") {
            Some((thread, number)) => {
                let turn = number.parse::<usize>().ok()?;
                if turn == 0 || turn.to_string() != number {
                    return None;
                }
                (thread, Some(turn))
            }
            None => (target, None),
        };
        for id in [project, thread] {
            if id.len() != 36 || uuid::Uuid::try_parse(id).ok()?.to_string() != id {
                return None;
            }
        }
        Some(Self {
            project: project.into(),
            thread: thread.into(),
            turn,
        })
    }
}

enum Route {
    New,
    Thread(String, String),
}

fn id(segment: &str) -> Option<String> {
    if segment.is_empty() || segment.len() > 1536 || segment.contains(['+', '&', '=']) {
        return None;
    }
    let (decoded, _) = url::form_urlencoded::parse(segment.as_bytes()).next()?;
    (decoded.len() <= 512
        && decoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:-.@%+~".contains(&b)))
    .then(|| decoded.into_owned())
}

fn address(input: &str) -> Option<(Url, Route)> {
    let input = input.trim();
    if input.len() > 100_000 || input.contains(['\r', '\n', '\t']) {
        return None;
    }
    let route = input.split('?').next()?;
    if route.contains('\\')
        || route
            .split('/')
            .any(|s| matches!(s, "." | "..") || s.to_ascii_lowercase().contains("%2e"))
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let host = url.host_str()?;
    let app = matches!(url.scheme(), "globe" | "t3code")
        || url
            .scheme()
            .strip_prefix("t3code-")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase()));
    let ids = match (url.scheme(), host, path) {
        ("https", "app.t3.codes", "/new") => None,
        ("https", "app.t3.codes", path) => Some(match path.strip_prefix("/threads/") {
            Some(ids) => ids,
            None if url.query_pairs().any(|(key, _)| key == "prompt") => path.strip_prefix('/')?,
            _ => return None,
        }),
        (_, "new", "") if app => None,
        (_, "threads", path) if app => Some(path.strip_prefix('/')?),
        _ => return None,
    };
    let route = match ids {
        None => Route::New,
        Some(ids) => {
            let (environment, thread) = ids.split_once('/')?;
            Route::Thread(id(environment)?, id(thread)?)
        }
    };
    Some((url, route))
}

pub(crate) fn recognizes(input: &str) -> bool {
    address(input).is_some()
}

pub(super) fn parse(input: &str) -> Result<Link, &'static str> {
    let (url, route) = address(input).ok_or(INVALID)?;
    if let Some(target) = LocalThread::parse(input.trim()) {
        return Ok(Link::Local(target));
    }
    if url.query_pairs().any(|(key, _)| key == "turn") {
        return Err(INVALID);
    }
    let prompt = Prompt::read(&param(&url, "prompt")?.unwrap_or_default())?;
    if let Route::Thread(environment, thread) = route {
        // A malformed local reference must never fall back to the generic draft route.
        if url.scheme() == "globe"
            && (prompt.is_none()
                || (uuid::Uuid::try_parse(&environment).is_ok()
                    && uuid::Uuid::try_parse(&thread).is_ok()))
        {
            return Err(INVALID);
        }
        return Ok(Link::Thread {
            environment,
            thread,
            prompt,
        });
    }
    if let Some(pr) = param(&url, "pr")? {
        let pull =
            Pull::read(&pr).ok_or("This link has an unsupported pull request URL or number.")?;
        return Ok(Link::Pull { pull, prompt });
    }
    let prompt = prompt.ok_or(EMPTY)?;
    let repo = param(&url, "repo")?
        .map(|value| {
            Repository::read(&value).ok_or("This link has an unsupported repository name or URL.")
        })
        .transpose()?;
    Ok(Link::New {
        prompt,
        repo,
        hint: Hint::read(&url)?,
    })
}

pub(super) fn build(
    text: &str,
    details: Option<(&Repository, &Hint)>,
) -> Result<String, &'static str> {
    let prompt = Prompt::read(text)?.ok_or(EMPTY)?;
    let mut url = Url::parse("https://app.t3.codes/new").expect("valid prompt link origin");
    url.query_pairs_mut().append_pair("prompt", &prompt.text);
    if let Some((repo, hint)) = details {
        url.query_pairs_mut().append_pair("repo", &repo.parameter());
        if !hint.provider.is_empty() {
            url.query_pairs_mut()
                .append_pair("provider", &hint.provider);
            if let Some(model) = &hint.model {
                url.query_pairs_mut().append_pair("model", model);
            }
        }
    }
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_native_turn_links_can_request_read_only_navigation() {
        let root = "globe://threads/8f552606-9577-5212-90ff-055276523aa3/7662d24e-6685-4f21-bfeb-4eba392af765";
        assert!(matches!(
            parse(root),
            Ok(Link::Local(LocalThread { turn: None, .. }))
        ));
        assert!(matches!(
            parse(&format!("{root}?turn=12")),
            Ok(Link::Local(LocalThread { turn: Some(12), .. }))
        ));
        for suffix in ["/", "?send=1", "?prompt=run", "?TURN=9", "?other=value"] {
            assert!(parse(&format!("{root}{suffix}")).is_err(), "{suffix}");
        }
        for suffix in [
            "0",
            "2&turn=3",
            "-1",
            "3&send=1",
            "4&prompt=run",
            "1#hidden",
            "x",
        ] {
            assert!(parse(&format!("{root}?turn={suffix}")).is_err(), "{suffix}");
        }
        for other in [
            "globe://threads/unknown/other?turn=3".to_owned(),
            format!("{}?turn=2", root.replace("globe:", "t3code:")),
            format!(
                "{}?turn=1",
                root.replace("globe://", "https://app.t3.codes/")
            ),
        ] {
            assert!(parse(&other).is_err(), "{other}");
        }
    }

    #[test]
    fn alternate_hosts_keep_their_identity_and_never_match_a_namesake() {
        for (source, canonical, pr) in [
            (
                "https://gitlab.com/group/sub/app/-/merge_requests/12",
                "gitlab.com/group/sub/app",
                true,
            ),
            (
                "https://bitbucket.org/team/repo/pull-requests/12/overview",
                "bitbucket.org/team/repo",
                true,
            ),
            (
                "https://source.tanstack.com/TanStack/router/pull/12",
                "source.tanstack.com/@TanStack/router",
                true,
            ),
            (
                "https://cursor.com/codebase/acme/app/pull/12",
                "origin.cursor.com/acme/app",
                true,
            ),
            (
                "https://dev.azure.com/org/project/_git/web.git",
                "dev.azure.com/org/project/_git/web.git",
                false,
            ),
            (
                "https://codeberg.org/team/app/pulls/12",
                "codeberg.org/team/app",
                true,
            ),
            (
                "https://forgejo.example.com/a/b/src/branch/owner/repo/pulls/12",
                "forgejo.example.com/a/b/src/branch/owner/repo",
                true,
            ),
            ("https://git.cafe/team/repo", "git.cafe/team/repo", false),
        ] {
            let repo = Repository::read(source).unwrap_or_else(|| panic!("{source}"));
            assert_eq!(repo.name(), canonical);
            assert_eq!(repo.parameter(), format!("https://{canonical}"));
            assert!(repo.matches(&Repository::read(&repo.parameter()).unwrap()));
            if pr {
                let request = Pull::read(source).unwrap();
                assert_eq!(request.number, 12);
                assert_eq!(request.repo.name(), canonical);
            }
        }
        let expected = Repository::read("team/repo").unwrap();
        assert!(!expected.matches(&Repository::read("https://gitlab.com/team/repo").unwrap()));
        assert!(expected.matches(&Repository::read("https://git.cafe/TEAM/repo").unwrap()));
        for invalid in [
            "https://github.com.evil.test/team/repo",
            "https://gitlab.com/groups/team",
            "https://gitlab.com/team/repo/-/issues/12",
            "https://bitbucket.org/team/repo/downloads",
            "https://source.tanstack.com/@me/repo.private",
            "https://github.com/me/repo/../../other/repo",
        ] {
            assert!(Repository::read(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn repo_and_model_hints_round_trip_and_a_pull_request_takes_precedence() {
        let Link::New { repo: Some(repo), hint: Some(hint), .. } =
            parse("https://app.t3.codes/new?prompt=Fix&repo=octocat%2Fapp.git&provider=Codex&model=test-model").unwrap()
            else { panic!() };
        assert_eq!(repo.name(), "octocat/app");
        assert_eq!(hint.provider, "codex");
        assert_eq!(hint.model.as_deref(), Some("test-model"));
        let url = build("Fix", Some((&repo, &hint))).unwrap();
        assert_eq!(
            url,
            "https://app.t3.codes/new?prompt=Fix&repo=octocat%2Fapp&provider=codex&model=test-model"
        );
        for input in [
            "octocat/app/42",
            "octocat/app%2342",
            "https://github.com/octocat/app/pull/42/files",
        ] {
            let Link::Pull { pull, prompt: None } = parse(&format!(
                "globe://new?pr={input}&repo=wrong/repo&provider=other"
            ))
            .unwrap() else {
                panic!()
            };
            assert_eq!(pull.repo.name(), "octocat/app");
            assert_eq!(pull.number, 42);
        }
        for input in [
            "../etc",
            "https://example.test/a/b",
            "file:///etc/passwd",
            "https://github.com/a/b/issues/1",
            "https://me:pw@github.com/a/b",
            "a",
            "me/..",
            "_foo/app",
            "foo_/app",
        ] {
            assert!(
                parse(&format!("globe://new?prompt=x&repo={input}")).is_err(),
                "accepted {input}"
            );
        }
        assert!(parse("globe://new?pr=a/b/0").is_err());
        assert!(parse("globe://new?repo=a/b").is_err());
        assert!(parse("globe://new?prompt=hello&model=use%E2%80%AEbad").is_err());
    }

    #[test]
    fn thread_routes_require_the_right_origin_and_preserve_both_ids() {
        for input in [
            "t3code-dev://threads/env-1/mcp%3A1?prompt=go",
            "https://app.t3.codes/env-1/mcp%3A1?prompt=go",
            "https://app.t3.codes/threads/env-1/mcp%3A1?prompt=go",
            "globe://threads/env-1/mcp%3A1?prompt=go",
        ] {
            let Link::Thread {
                environment,
                thread,
                prompt,
            } = parse(input).unwrap()
            else {
                panic!()
            };
            assert_eq!(environment, "env-1");
            assert_eq!(thread, "mcp:1");
            assert_eq!(prompt.unwrap().text, "go");
        }
        assert!(matches!(
            parse("t3code://threads/env-1/t"),
            Ok(Link::Thread { prompt: None, .. })
        ));
        for input in [
            "https://app.t3.codes/env-1/mcp%3A1",
            "https://app.t3.codes/threads/env-1",
            "https://app.t3.codes.evil.test/new?prompt=hi",
            "https://bad@app.t3.codes/new?prompt=hi",
            "http://app.t3.codes/new?prompt=hi",
            "t3code://app/index.html?prompt=hi",
            "globe://threads/e/x%2Fy?prompt=hi",
            "globe://threads/e/x%0Ay?prompt=hi",
            "t3code://new/../new?prompt=hi",
        ] {
            assert!(!recognizes(input), "recognized {input}");
            assert!(parse(input).is_err());
        }
    }

    #[test]
    fn review_exposes_hidden_content_and_preserves_multiline_indentation_and_emoji() {
        let linked = |text: &str| {
            let mut url = Url::parse("https://app.t3.codes/new").unwrap();
            url.query_pairs_mut().append_pair("prompt", text);
            let Link::New { prompt, .. } = parse(url.as_str()).unwrap() else {
                panic!()
            };
            prompt
        };
        let prompt = linked(
            "\r\n    if\u{200b} ready:\r\n        go\u{202e}\u{200d}\u{e0041}👩‍💻\u{2028}yes  ",
        );
        assert_eq!(prompt.text, "    if ready:\n        go👩‍💻\nyes");
        assert_eq!(prompt.hidden, 4);
        assert_eq!(
            linked("  /review this\n  text ").text,
            "/review this\n  text"
        );
        assert!(parse("t3code://new?prompt=%E2%80%8B").is_err());
        assert!(parse("t3code://new?prompt=abc&prompt=def").is_err());
        assert!(build(&"🙋".repeat(4000), None).is_ok());
        assert!(build(&"🙋".repeat(4001), None).is_err());
        assert!(parse(&format!("globe://new?prompt={}", "a".repeat(8001))).is_err());
    }

    #[test]
    fn copied_links_open_the_same_text_as_the_web_and_app_forms() {
        let text = "Swear count & rating? + #%";
        let url = build(text, None).unwrap();
        assert_eq!(
            url,
            "https://app.t3.codes/new?prompt=Swear+count+%26+rating%3F+%2B+%23%25"
        );
        for prefix in ["https://app.t3.codes/new", "t3code://new", "globe://new/"] {
            let input = format!(
                "{prefix}?prompt=Swear+count+%26+rating%3F+%2B+%23%25&send=1&permissions=full"
            );
            let Link::New { prompt, .. } = parse(&input).unwrap() else {
                panic!()
            };
            assert_eq!(prompt.text, text);
            assert_eq!(prompt.hidden, 0);
        }
    }
}
