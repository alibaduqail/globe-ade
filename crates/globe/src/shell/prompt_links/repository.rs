//! Only recognized source-control URLs can suggest a local project. No URL
//! from a prompt is fetched, passed to Git or used as a filesystem path.
use url::Url;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Repository {
    host: String,
    path: String,
}

pub(super) struct Pull {
    pub repo: Repository,
    pub number: u64,
}

fn segment(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 255
        && !text.bytes().all(|b| b == b'.')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn github(owner: &str, name: &str) -> bool {
    owner.len() <= 39
        && segment(owner)
        && owner.as_bytes()[0].is_ascii_alphanumeric()
        && !owner.ends_with('_')
        && !owner.contains('.')
        && name.len() <= 100
        && segment(name)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(in crate::shell) fn github_pull(value: &str) -> Option<(String, u64)> {
    let (repo, number) = page(value)?;
    (repo.host == "github.com" && value.starts_with("https://")).then_some((repo.path, number?))
}

fn number(value: &str) -> Option<u64> {
    let n = value.parse().ok()?;
    (value.bytes().all(|b| b.is_ascii_digit()) && n > 0 && n <= 9_007_199_254_740_991).then_some(n)
}

impl Repository {
    pub(super) fn read(input: &str) -> Option<Self> {
        let input = input.trim();
        if let Some((owner, name)) = input.split_once('/')
            && !owner.contains(':')
        {
            return Self::from_parts("github.com", &[owner, name]);
        }
        page(input).map(|(repository, _)| repository)
    }

    fn from_parts(host: &str, parts: &[&str]) -> Option<Self> {
        if parts.len() < 2 {
            return None;
        }
        let mut parts = parts.to_vec();
        let name = parts.last_mut()?;
        if !azure(host) && name.to_ascii_lowercase().ends_with(".git") {
            *name = &name[..name.len() - 4];
        }
        if host == "source.tanstack.com" {
            if name.to_ascii_lowercase().ends_with(".private") {
                return None;
            }
            parts[0] = parts[0].strip_prefix('@').unwrap_or(parts[0]);
        }
        if !parts.iter().all(|part| segment(part))
            || (host == "github.com" && !github(parts[0], parts[1]))
        {
            return None;
        }
        let mut path = parts.join("/");
        if host == "source.tanstack.com" {
            path.insert(0, '@');
        }
        Some(Self {
            host: host.to_owned(),
            path,
        })
    }

    pub(super) fn name(&self) -> String {
        if self.host == "github.com" {
            self.path.clone()
        } else {
            format!("{}/{}", self.host, self.path)
        }
    }

    pub(super) fn parameter(&self) -> String {
        if self.host == "github.com" {
            self.path.clone()
        } else {
            format!("https://{}", self.name())
        }
    }

    pub(super) fn matches(&self, checkout: &Self) -> bool {
        let mirror = self.host == "github.com"
            && matches!(checkout.host.as_str(), "git.cafe" | "staging.git.cafe");
        (mirror || self.host == checkout.host) && self.path.eq_ignore_ascii_case(&checkout.path)
    }
}

impl Pull {
    pub(super) fn url(&self) -> String {
        let host = self.repo.host.as_str();
        let (host, route) = match host {
            "gitlab.com" => (host, "-/merge_requests"),
            "bitbucket.org" => (host, "pull-requests"),
            "origin.cursor.com" => ("cursor.com/codebase", "pull"),
            host if azure(host) => (host, "pullrequest"),
            host if host == "codeberg.org"
                || host.starts_with("gitea.")
                || host.starts_with("forgejo.") =>
            {
                (host, "pulls")
            }
            _ => (host, "pull"),
        };
        format!("https://{host}/{}/{route}/{}", self.repo.path, self.number)
    }

    pub(super) fn read(input: &str) -> Option<Self> {
        let input = input.trim();
        if !input.contains(':') {
            let (repo, n) = input.rsplit_once(['/', '#'])?;
            return Some(Self {
                repo: Repository::read(repo)?,
                number: number(n)?,
            });
        }
        let (repo, n) = page(input)?;
        Some(Self { repo, number: n? })
    }
}

fn azure(host: &str) -> bool {
    host == "dev.azure.com"
        || host.ends_with(".dev.azure.com")
        || host.ends_with(".visualstudio.com")
}

fn page(input: &str) -> Option<(Repository, Option<u64>)> {
    if input.len() > 2048
        || input.contains(['\\', '\n', '\r', '\t'])
        || input
            .split(['?', '#'])
            .next()?
            .split('/')
            .any(|s| matches!(s, ".." | ".") || s.contains('%'))
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = match url.host_str()? {
        "www.github.com" => "github.com",
        "altssh.bitbucket.org" => "bitbucket.org",
        host => host,
    };
    let path: Vec<_> = url
        .path()
        .strip_prefix('/')?
        .trim_end_matches('/')
        .split('/')
        .collect();
    let (host, path) = match (host, path.as_slice()) {
        ("cursor.com" | "www.cursor.com", ["codebase", tail @ ..]) => ("origin.cursor.com", tail),
        pair => pair,
    };
    let (depth, pull_route) = match host {
        "github.com"
        | "origin.cursor.com"
        | "source.tanstack.com"
        | "git.cafe"
        | "staging.git.cafe" => (2, "pull"),
        "bitbucket.org" => (2, "pull-requests"),
        "gitlab.com" => {
            if path.first() == Some(&"groups") {
                return None;
            }
            let depth = path.iter().position(|s| *s == "-").unwrap_or(path.len());
            let pull = match &path[depth..] {
                ["-", "merge_requests", n, ..] => Some(number(n)?),
                ["-", "issues" | "work_items", ..] => return None,
                _ => None,
            };
            return Some((Repository::from_parts(host, &path[..depth])?, pull));
        }
        host if azure(host) => (path.iter().position(|s| *s == "_git")? + 2, "pullrequest"),
        host if host == "codeberg.org"
            || host.starts_with("forgejo.")
            || host.starts_with("gitea.") =>
        {
            let depth = if host == "codeberg.org" {
                2
            } else {
                path.iter()
                    .rposition(|s| matches!(*s, "commit" | "pulls"))
                    .unwrap_or(path.len())
            };
            (depth, "pulls")
        }
        _ => return None,
    };
    let (parts, tail) = path.split_at_checked(depth)?;
    let pull = match tail {
        [] => None,
        [route, n, ..] if *route == pull_route => Some(number(n)?),
        ["pulls", n, ..] if host.ends_with("git.cafe") => Some(number(n)?),
        ["src" | "commits" | "branch" | "branches" | "pipelines", ..]
            if host == "bitbucket.org" =>
        {
            None
        }
        ["commit", hash]
            if hash.len() >= 7
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && (!host.ends_with("git.cafe") || hash.len() == 40) =>
        {
            None
        }
        [
            "tree" | "blob" | "blame" | "raw" | "commits" | "compare" | "releases" | "tags"
            | "branches" | "actions" | "discussions" | "wiki",
            ..,
        ] if matches!(
            host,
            "github.com" | "origin.cursor.com" | "source.tanstack.com"
        ) =>
        {
            None
        }
        ["src" | "branches" | "commits", ..] if host == "codeberg.org" => None,
        _ => return None,
    };
    Some((Repository::from_parts(host, parts)?, pull))
}
