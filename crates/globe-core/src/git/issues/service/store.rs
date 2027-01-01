//! Connections belong to one project in the private profile. The file names a token and never
//! holds one. Tokens never enter a repository, a command line or a shared session either.
use super::super::{FAILED, Host, Target, Workspace};
use super::{decode, origin::Origin, vault};
use crate::{
    credentials,
    git::{Stop, command::text},
};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize, Serializer, ser::Error as _};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fmt,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::Mutex,
    time::Duration,
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const FILE: &str = "issue-trackers.json";
const LIMIT: u64 = 256 * 1024;
const PRIVATE: &str = "Globe needs a private issue-trackers.json file in its profile. The existing file was left untouched.";
const TOKEN: &str = "Enter an API token, or an op://vault/item/field reference.";
const SAVE: &str = "Could not save the tracker connection in the Globe profile.";
const STORED: &str = "saved:";
static SAVING: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Linear,
    Jira,
    Azure,
    Bitbucket,
    /// Jira Data Center or Server at an address that the user typed in.
    #[serde(rename = "jira-data-center")]
    JiraDataCenter,
    /// An Azure DevOps Server collection at an address that the user typed in.
    #[serde(rename = "azure-devops-server")]
    AzureServer,
    /// Bitbucket Data Center or Server at an address that the user typed in.
    #[serde(rename = "bitbucket-data-center")]
    BitbucketDataCenter,
}

impl Service {
    pub const CLOUD: [Self; 4] = [Self::Linear, Self::Jira, Self::Azure, Self::Bitbucket];
    /// Each one is used only after the user chooses it and types its address.
    pub const SERVERS: [Self; 3] = [
        Self::JiraDataCenter,
        Self::AzureServer,
        Self::BitbucketDataCenter,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Jira => "Jira Cloud",
            Self::Azure => "Azure DevOps",
            Self::Bitbucket => "Bitbucket Cloud",
            Self::JiraDataCenter => "Jira Data Center",
            Self::AzureServer => "Azure DevOps Server",
            Self::BitbucketDataCenter => "Bitbucket Data Center",
        }
    }

    pub fn tracker(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Jira => "jira",
            Self::Azure => "azure-devops",
            Self::Bitbucket => "bitbucket",
            Self::JiraDataCenter => "jira-data-center",
            Self::AzureServer => "azure-devops-server",
            Self::BitbucketDataCenter => "bitbucket-data-center",
        }
    }

    /// A server has no domain of its own. Its address is the first part of the repository.
    pub fn domain(self) -> &'static str {
        match self {
            Self::Linear => "linear.app",
            Self::Jira => "atlassian.net",
            Self::Azure => "dev.azure.com",
            Self::Bitbucket => "bitbucket.org",
            Self::JiraDataCenter | Self::AzureServer | Self::BitbucketDataCenter => self.tracker(),
        }
    }

    /// The address came from the user, not from the service's own domain.
    pub fn self_managed(self) -> bool {
        Self::SERVERS.contains(&self)
    }

    /// Bitbucket Cloud has no issues any more, so its pull requests take their place.
    pub fn noun(self) -> &'static str {
        match self {
            Self::Linear | Self::Jira | Self::JiraDataCenter => "issue",
            Self::Azure | Self::AzureServer => "work item",
            Self::Bitbucket | Self::BitbucketDataCenter => "pull request",
        }
    }

    /// Linear names its workspace once the key is accepted.
    pub fn site_label(self) -> Option<&'static str> {
        match self {
            Self::Linear => None,
            Self::Jira => Some("Site, such as acme.atlassian.net"),
            Self::Azure => Some("Organization"),
            Self::Bitbucket => Some("Workspace"),
            Self::JiraDataCenter => Some("Server address, such as https://jira.example.com"),
            Self::AzureServer => {
                Some("Collection address, such as https://devops.example.com/tfs/DefaultCollection")
            }
            Self::BitbucketDataCenter => {
                Some("Server address, such as https://bitbucket.example.com")
            }
        }
    }

    pub fn scope_label(self) -> &'static str {
        match self {
            Self::Linear => "Team key, such as ENG",
            Self::Jira | Self::JiraDataCenter => "Project key, such as ENG",
            Self::Azure | Self::AzureServer => "Project",
            Self::Bitbucket => "Repository",
            Self::BitbucketDataCenter => "Project key and repository, such as PROJ/app",
        }
    }

    pub fn needs_email(self) -> bool {
        matches!(self, Self::Jira | Self::Bitbucket)
    }

    /// Checks a site and a scope, and writes them as the service does.
    pub(super) fn place(self, site: &str, scope: &str) -> Result<(String, String), String> {
        let (site, scope) = (site.trim(), scope.trim());
        let slug = |s: &str| {
            !s.is_empty()
                && s.len() <= 100
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        let repository = |s: &str| {
            !matches!(s, "" | "." | "..")
                && s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        match self {
            Self::Linear => {
                let key = scope.to_ascii_uppercase();
                if !(site.is_empty() || slug(site)) || !valid_key(&key) {
                    return Err("Enter a Linear team key, such as ENG.".into());
                }
                Ok((site.to_ascii_lowercase(), key))
            }
            Self::Jira => {
                let site = site.to_ascii_lowercase();
                let site = site.strip_prefix("https://").unwrap_or(&site);
                let site = site.strip_suffix('/').unwrap_or(site);
                let name = site.strip_suffix(".atlassian.net").unwrap_or(site);
                // The email and token go to this address, so no other domain is accepted.
                if !slug(name) {
                    return Err("Enter the Jira Cloud site as yourteam.atlassian.net.".into());
                }
                let key = scope.to_ascii_uppercase();
                if !valid_key(&key) {
                    return Err("Enter a Jira project key, such as ENG.".into());
                }
                Ok((format!("{name}.atlassian.net"), key))
            }
            Self::Azure => {
                if !slug(site) || !azure_project(scope) {
                    return Err("Enter the Azure DevOps organization and project names.".into());
                }
                Ok((site.into(), scope.into()))
            }
            Self::Bitbucket => {
                if !repository(site) || !repository(scope) {
                    return Err("Enter the Bitbucket workspace and repository names.".into());
                }
                Ok((site.into(), scope.into()))
            }
            Self::JiraDataCenter => {
                let site = Origin::typed(site)?.site();
                let key = scope.to_ascii_uppercase();
                if !valid_key(&key) {
                    return Err("Enter a Jira project key, such as ENG.".into());
                }
                Ok((site, key))
            }
            Self::AzureServer => {
                let site = Origin::typed(site)?.site();
                if !azure_project(scope) {
                    return Err("Enter the Azure DevOps project name.".into());
                }
                Ok((site, scope.into()))
            }
            Self::BitbucketDataCenter => {
                let site = Origin::typed(site)?.site();
                // Personal repositories, under ~name, have other web addresses.
                let names = scope.split_once('/').filter(|(project, name)| {
                    project.len() <= 128
                        && project.starts_with(|c: char| c.is_ascii_alphabetic())
                        && project
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        && repository(name)
                });
                let Some((project, name)) = names else {
                    return Err(
                        "Enter the Bitbucket project key and repository, such as PROJ/app.".into(),
                    );
                };
                Ok((
                    site,
                    format!(
                        "{}/{}",
                        project.to_ascii_uppercase(),
                        name.to_ascii_lowercase()
                    ),
                ))
            }
        }
    }
}

fn azure_project(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && !matches!(name, "." | "..")
        && !name
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|;#$*{},+=[]".contains(c))
}

pub(super) fn valid_key(key: &str) -> bool {
    key.len() <= 50
        && key.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn unavailable() -> String {
    format!(
        "Globe could not use the {}. Unlock it and try again, or enter an op://vault/item/field reference.",
        vault::NAME
    )
}

#[derive(Clone, PartialEq, Eq)]
struct Secret(String);

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
enum Token {
    /// 1Password keeps it.
    Reference(String),
    /// The vault keeps it. This is one part of the item's name. See [`Connection::item`].
    Stored(Uuid),
    /// Typed in and not saved yet.
    Pasted(Secret),
}

impl TryFrom<String> for Token {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.starts_with("op://") {
            return Ok(Self::Reference(text));
        }
        text.strip_prefix(STORED)
            .and_then(|id| Uuid::parse_str(id).ok())
            .map(Self::Stored)
            .ok_or(PRIVATE)
    }
}

impl Serialize for Token {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Reference(reference) => serializer.serialize_str(reference),
            Self::Stored(id) => serializer.collect_str(&format_args!("{STORED}{id}")),
            Self::Pasted(_) => Err(S::Error::custom(SAVE)),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    service: Service,
    site: String,
    scope: String,
    email: String,
    token: Token,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

impl Connection {
    pub fn new(
        service: Service,
        site: &str,
        scope: &str,
        email: &str,
        token: &str,
    ) -> Result<Self, String> {
        let (site, scope) = service.place(site, scope)?;
        let token = token.trim();
        let connection = Self {
            service,
            site,
            scope,
            email: if service.needs_email() {
                email.trim().into()
            } else {
                String::new()
            },
            token: if token.starts_with("op://") {
                Token::Reference(token.into())
            } else {
                Token::Pasted(Secret(token.into()))
            },
        };
        connection.validate()?;
        Ok(connection)
    }

    fn validate(&self) -> Result<(), String> {
        let place = self.service.place(&self.site, &self.scope)?;
        if (&place.0, &place.1) != (&self.site, &self.scope) {
            return Err(PRIVATE.into());
        }
        let email = self.email.as_str();
        let plain = email.len() <= 254
            && email.contains('@')
            && email
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b':' | b'"' | b'\\'));
        if self.service.needs_email() && !plain {
            return Err("Enter the email address of your Atlassian account.".into());
        }
        match &self.token {
            Token::Reference(reference) => {
                credentials::check_reference(reference).map_err(Into::into)
            }
            Token::Stored(_) => Ok(()),
            Token::Pasted(secret) => {
                credentials::check_key(secret.0.as_bytes()).map_err(|_| TOKEN.into())
            }
        }
    }

    pub(super) fn service(&self) -> Service {
        self.service
    }
    pub(super) fn site(&self) -> &str {
        &self.site
    }
    pub(super) fn scope(&self) -> &str {
        &self.scope
    }
    pub(super) fn email(&self) -> &str {
        &self.email
    }

    pub(super) fn set_workspace(&mut self, site: &str) -> Result<(), String> {
        let (site, scope) = self.service.place(site, &self.scope)?;
        if site.is_empty() {
            return Err(super::INVALID.into());
        }
        self.site = site;
        self.scope = scope;
        Ok(())
    }

    pub(super) fn target(&self) -> Target {
        Target {
            host: Host::Service(self.service),
            repository: format!("{}/{}", self.site, self.scope),
        }
    }

    /// The name of this token in the vault. Everything that decides who gets the token is part
    /// of it, so an edited or copied connection finds nothing.
    fn item(&self, profile: &Path, project: &Path) -> Result<Option<String>, String> {
        use std::fmt::Write;
        let Token::Stored(id) = &self.token else {
            return Ok(None);
        };
        let profile = profile.canonicalize().map_err(|_| PRIVATE)?;
        let mut hash = Sha256::new();
        for part in [
            profile.as_os_str().as_encoded_bytes(),
            project.as_os_str().as_encoded_bytes(),
            self.service.tracker().as_bytes(),
            self.site.as_bytes(),
            self.scope.as_bytes(),
            self.email.as_bytes(),
            id.as_bytes(),
        ] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
        // Hexadecimal never starts with a dash, which secret-tool would read as an option.
        let mut name = String::with_capacity(64);
        for byte in hash.finalize() {
            let _ = write!(name, "{byte:02x}");
        }
        Ok(Some(name))
    }

    pub(super) fn token(
        &self,
        profile: &Path,
        project: &Path,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<Zeroizing<String>, String> {
        let mut bytes = match &self.token {
            Token::Pasted(secret) => return Ok(Zeroizing::new(secret.0.clone())),
            Token::Reference(reference) => credentials::read(None, reference, timeout, cancelled)?,
            Token::Stored(_) => {
                let item = self.item(profile, project)?.ok_or(PRIVATE)?;
                vault::read(&item, &cancelled)
                    .map_err(|()| unavailable())?
                    .ok_or_else(|| {
                        format!(
                            "The {} has no token for this connection. Connect this tracker again.",
                            vault::NAME
                        )
                    })?
            }
        };
        credentials::check_key(&bytes).map_err(|_| TOKEN)?;
        String::from_utf8(std::mem::take(&mut *bytes))
            .map(Zeroizing::new)
            .map_err(|_| TOKEN.into())
    }

    /// The cloud service, site and scope that the project's own remote points to. This only
    /// fills in the form. Nothing is contacted until the user connects, and a server's address
    /// is never taken from a remote.
    pub fn suggest(workspace: &Workspace) -> Option<(Service, String, String)> {
        let url = remote(workspace)?;
        if url.port().is_some() {
            return None;
        }
        let parts = segments(&url)?;
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let host = url.host_str()?;
        // Older Azure remotes can include the collection before the project.
        let parts = match parts.as_slice() {
            [collection, rest @ ..]
                if rest.len() == 3
                    && host.ends_with(".visualstudio.com")
                    && collection.eq_ignore_ascii_case("defaultcollection") =>
            {
                rest
            }
            other => other,
        };
        let (service, site, scope) = match (host, parts) {
            ("bitbucket.org", [workspace, repository]) => (
                Service::Bitbucket,
                *workspace,
                repository.strip_suffix(".git").unwrap_or(repository),
            ),
            ("dev.azure.com", [organization, project, "_git", _])
            | ("ssh.dev.azure.com", ["v3", organization, project, _])
            | ("dev.azure.com", [organization, "_git", project]) => {
                (Service::Azure, *organization, *project)
            }
            (host, [project, "_git", _]) => (
                Service::Azure,
                host.strip_suffix(".visualstudio.com")?,
                *project,
            ),
            _ => return None,
        };
        let (site, scope) = service.place(site, scope).ok()?;
        Some((service, site, scope))
    }
}

/// The address of `origin`, which the repository chose. It suggests and checks names only.
fn remote(workspace: &Workspace) -> Option<url::Url> {
    let raw = text(
        workspace.project(),
        &["remote", "get-url", "--all", "origin"].map(OsStr::new),
    )
    .ok()?;
    if raw.contains(char::is_whitespace) {
        return None;
    }
    let address = match raw.strip_prefix("git@") {
        Some(scp) => format!("ssh://git@{}", scp.replacen(':', "/", 1)),
        None => raw,
    };
    let url = url::Url::parse(&address).ok()?;
    matches!(url.scheme(), "https" | "ssh").then_some(url)
}

fn segments(url: &url::Url) -> Option<Vec<String>> {
    let parts = url
        .path_segments()?
        .map(decode)
        .collect::<Option<Vec<_>>>()?;
    Some(parts.into_iter().filter(|p| !p.is_empty()).collect())
}

/// Whether `origin` ends in this project and repository, as Bitbucket Data Center writes its
/// clone addresses: `…/scm/proj/app.git` or `ssh://…:7999/proj/app.git`. Its host is not
/// compared, because only the address that the user typed is trusted.
pub(super) fn cloned(workspace: &Workspace, project: &str, repository: &str) -> bool {
    let Some(parts) = remote(workspace).as_ref().and_then(segments) else {
        return false;
    };
    match parts.as_slice() {
        [.., owner, name] => {
            let name = name.strip_suffix(".git").unwrap_or(name);
            owner.eq_ignore_ascii_case(project) && name.eq_ignore_ascii_case(repository)
        }
        _ => false,
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    projects: BTreeMap<String, Connection>,
}

fn read(profile: &Path) -> Result<Saved, String> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = match rustix::fs::open(profile.join(FILE), flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(Saved::default()),
        Err(_) => return Err(PRIVATE.into()),
    };
    let meta = file.metadata().map_err(|_| PRIVATE)?;
    if !meta.is_file()
        || meta.len() > LIMIT
        || meta.mode() & 0o077 != 0
        || meta.nlink() != 1
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return Err(PRIVATE.into());
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| PRIVATE)?;
    if bytes.len() as u64 > LIMIT {
        return Err(PRIVATE.into());
    }
    let saved: Saved = crate::strict_json::parse(&bytes)
        .and_then(serde_json::from_value)
        .map_err(|_| PRIVATE)?;
    for connection in saved.projects.values() {
        connection.validate().map_err(|_| PRIVATE)?;
        if connection.site.is_empty() {
            return Err(PRIVATE.into());
        }
    }
    Ok(saved)
}

pub(super) fn find(profile: &Path, project: &Path) -> Result<Option<Connection>, String> {
    let key = project.to_str().ok_or(PRIVATE)?;
    Ok(read(profile)?.projects.remove(key))
}

fn write(profile: &Path, saved: &Saved) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(saved).map_err(|_| SAVE)?;
    if bytes.len() as u64 > LIMIT {
        return Err("Too many saved tracker connections.".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(profile).map_err(|_| SAVE)?;
    file.write_all(&bytes).map_err(|_| SAVE)?;
    file.as_file().sync_all().map_err(|_| SAVE)?;
    file.persist(profile.join(FILE)).map_err(|_| SAVE)?;
    File::open(profile)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| SAVE.into())
}

fn unchanged(saved: &Saved, key: &str, expected: Option<&Connection>) -> Result<(), String> {
    (saved.projects.get(key) == expected)
        .then_some(())
        .ok_or_else(|| "The tracker connection changed. Reopen Issues before editing it.".into())
}

/// Saves a connection that was tried, and returns it as saved. A pasted token goes into the
/// vault under a new name first. The one it replaces stays until the file names the new one.
pub(super) fn connect(
    profile: &Path,
    project: &Path,
    expected: Option<&Connection>,
    mut next: Connection,
    stop: &Stop,
) -> Result<Connection, String> {
    let key = project.to_str().ok_or(PRIVATE)?;
    let _locked = SAVING.lock().map_err(|_| PRIVATE)?;
    let mut saved = read(profile)?;
    unchanged(&saved, key, expected)?;
    std::fs::create_dir_all(profile).map_err(|_| SAVE)?;
    let old = match expected {
        Some(connection) => connection.item(profile, project)?,
        None => None,
    };
    let pasted = match &next.token {
        Token::Pasted(secret) => Some(secret.clone()),
        _ => None,
    };
    if pasted.is_some() {
        next.token = Token::Stored(Uuid::new_v4());
    }
    let new = next.item(profile, project)?;
    if let Some(item) = &new {
        // Asks for the vault before anything in it could need cleaning up.
        vault::read(item, &|| stop.stopped()).map_err(|()| unavailable())?;
    }
    saved.projects.insert(key.into(), next.clone());

    let stored = match (&new, &pasted) {
        (Some(item), Some(secret)) => {
            vault::write(item, secret.0.as_bytes(), &|| stop.stopped()).map_err(|()| unavailable())
        }
        _ => Ok(()),
    };
    let result = if stop.stopped() {
        Err(FAILED.into())
    } else {
        stored.and_then(|()| write(profile, &saved))
    };
    if let Err(why) = result {
        // The file can already name the new token if only the last step of saving failed. A
        // write that failed or was cancelled can still have stored it.
        let named = find(profile, project).is_ok_and(|found| found.as_ref() == Some(&next));
        if !named
            && let Some(item) = new
            && vault::delete(&item).is_err()
        {
            return Err(format!(
                "{why} The token may still be in the {}. Revoke it at the service.",
                vault::NAME
            ));
        }
        return Err(why);
    }
    if let Some(item) = old
        && vault::delete(&item).is_err()
    {
        return Err(format!(
            "The new connection is saved, but the previous token is still in the {}. Revoke that token at the service, then reopen Issues.",
            vault::NAME
        ));
    }
    Ok(next)
}

/// Removes the token before the connection, so that a failure leaves something to try again.
pub(super) fn disconnect(
    profile: &Path,
    project: &Path,
    expected: &Connection,
) -> Result<(), String> {
    let key = project.to_str().ok_or(PRIVATE)?;
    let _locked = SAVING.lock().map_err(|_| PRIVATE)?;
    let mut saved = read(profile)?;
    unchanged(&saved, key, Some(expected))?;
    if let Some(item) = expected.item(profile, project)? {
        vault::delete(&item).map_err(|()| {
            format!(
                "Globe could not remove the token from the {}, so this project is still connected. Unlock it and try again.",
                vault::NAME
            )
        })?;
    }
    saved.projects.remove(key);
    write(profile, &saved)
}
