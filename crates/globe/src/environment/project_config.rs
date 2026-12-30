//! One bounded, data-only reader for project settings, actions and repository discovery.
use crate::spaces::{InheritedWorkspace, ThreadEnvMode};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectFile {
    #[serde(default, deserialize_with = "declared_workspace")]
    default_thread_env_mode: Option<ThreadEnvMode>,
    #[serde(default, deserialize_with = "relative_path")]
    pub(crate) icon_path: Option<PathBuf>,
    #[serde(default, deserialize_with = "submodules")]
    pub(crate) worktree_submodules: Option<Submodules>,
    #[serde(default, deserialize_with = "relative_path")]
    pub(crate) worktree_sparse_patterns_path: Option<PathBuf>,
    #[serde(default, deserialize_with = "layout")]
    pub(crate) worktree_layout: Option<Layout>,
    #[serde(default, deserialize_with = "scripts")]
    pub(crate) scripts: Vec<Script>,
    #[serde(default)]
    pub(crate) ignore_repositories: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Submodules {
    #[default]
    Recursive,
    TopLevel,
    None,
}

fn submodules<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Submodules>, D::Error> {
    let name = String::deserialize(de)?;
    Submodules::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(name)).map(Some)
}

fn relative_path<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<PathBuf>, D::Error> {
    let value = String::deserialize(de)?;
    let path = Path::new(value.trim());
    if value.encode_utf16().count() > 512
        || value.chars().any(char::is_control)
        || path
            .components()
            .any(|c| !matches!(c, Component::CurDir | Component::Normal(_)))
        || path.file_name().is_none()
    {
        return Err(serde::de::Error::custom(
            "Expected a relative project file path",
        ));
    }
    Ok(Some(path.to_owned()))
}

#[derive(Deserialize)]
pub(crate) struct Layout {
    #[serde(deserialize_with = "layout_command")]
    pub(crate) create: String,
    #[serde(default, deserialize_with = "optional_layout_command")]
    pub(crate) remove: Option<String>,
}

// Serde also accepts positional arrays for a struct. Configuration commands
// must name their fields so an invalid declaration cannot become an action.
#[derive(Deserialize)]
struct Object<T> {
    #[serde(flatten)]
    item: T,
}

fn layout<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Layout>, D::Error> {
    Ok(Some(Object::<Layout>::deserialize(de)?.item))
}

fn scripts<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Script>, D::Error> {
    let list = Vec::<Object<Script>>::deserialize(de)?;
    Ok(list.into_iter().map(|o| o.item).collect())
}

fn optional_layout_command<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<String>, D::Error> {
    layout_command(de).map(Some)
}

fn layout_command<'de, D: serde::Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let value = String::deserialize(de)?;
    if value.trim().is_empty() || value.encode_utf16().count() > 4096 || value.contains('\0') {
        return Err(serde::de::Error::custom("Expected a worktree command"));
    }
    Ok(value.trim().to_owned())
}

// The contract permits an absent key, but a declared value must be a mode.
fn declared_workspace<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<ThreadEnvMode>, D::Error> {
    // A serde unit variant can also be encoded as {"local": null}. T3
    // accepts only strings, so never select a checkout from that object.
    let name = String::deserialize(de)?;
    ThreadEnvMode::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(name))
        .map(Some)
}

pub(crate) fn inherited_workspace(root: &Path) -> InheritedWorkspace {
    read(root).map_or_else(InheritedWorkspace::Unavailable, |file| file.workspace())
}

impl ProjectFile {
    pub(crate) fn workspace(&self) -> InheritedWorkspace {
        self.default_thread_env_mode
            .map_or(InheritedWorkspace::BuiltIn, InheritedWorkspace::File)
    }
}

pub(crate) use globe_core::runtime::repositories::actions::{MAX_SCRIPTS, Script, ScriptIcon};

const MAX_BYTES: u64 = 1 << 20;

pub(crate) fn preview_allowed(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty()
        && !host.contains('@')
        && !url.contains('\\')
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        && url.len() <= 8192
        && globe_core::readable::visible(url) == url
        && url::Url::parse(url).is_ok_and(|parsed| parsed.has_host())
}

fn normalize(script: &mut Script) -> Result<(), &'static str> {
    script.name = script.name.trim().to_owned();
    script.command = script.command.trim().to_owned();
    if script.name.is_empty()
        || script.name.contains('\0')
        || script.command.is_empty()
        || script.command.contains('\0')
    {
        return Err("Each script needs a name and command.");
    }
    Ok(())
}

pub(crate) fn actions<'a>(
    local: &'a [Script],
    shared: &'a [Script],
) -> impl Iterator<Item = &'a Script> {
    local.iter().chain(
        shared
            .iter()
            .filter(|s| !local.iter().any(|saved| saved.name == s.name)),
    )
}

pub(crate) fn save_script(
    local: &mut Vec<Script>,
    previous: Option<&Script>,
    mut script: Script,
) -> Result<(), &'static str> {
    normalize(&mut script)?;
    if script
        .preview_url
        .as_ref()
        .is_some_and(|url| !preview_allowed(url))
    {
        return Err("Enter an HTTP or HTTPS preview address, or clear it.");
    }
    if local
        .iter()
        .any(|s| Some(s) != previous && s.name == script.name)
    {
        return Err("A local action already has that name.");
    }
    let index = previous
        .map(|old| {
            local
                .iter()
                .position(|item| item == old)
                .ok_or("The saved action changed. Reopen the editor.")
        })
        .transpose()?;
    if let Some(old) = previous {
        // Approval records include the original Script verbatim. Keep a legacy
        // action byte-for-byte identical when the user saves without changes.
        let assigned = std::mem::replace(&mut script.id, old.id.clone());
        if &script == old {
            return Ok(());
        }
        script.id = script.id.or(assigned);
    }
    if index.is_none() && local.len() >= MAX_SCRIPTS {
        return Err("A project can save at most 50 local actions.");
    }
    let size =
        |s: &Script| s.command.len() + s.name.len() + s.preview_url.as_ref().map_or(0, String::len);
    if local
        .iter()
        .filter(|s| Some(*s) != previous)
        .map(size)
        .sum::<usize>()
        + size(&script)
        > MAX_BYTES as usize
    {
        return Err("Keep local actions under 1 MiB in total.");
    }
    match index {
        Some(index) => local[index] = script,
        None => local.push(script),
    }
    Ok(())
}

/// T3's shared schemaJson.ts permits a BOM, comments and trailing commas.
/// Work in place so a large file stays bounded. Leave the contents of quoted
/// commands untouched, including escaped quotes and URLs.
pub(crate) fn project_json<T: DeserializeOwned>(bytes: &mut [u8]) -> Result<T, &'static str> {
    const INVALID: &str = "Invalid project configuration. Check the JSON and field types.";
    let bytes = if bytes.starts_with(b"\xef\xbb\xbf") {
        &mut bytes[3..]
    } else {
        bytes
    };
    let mut at = 0;
    let mut last = None;
    let mut comma = None;
    while let Some(&token) = bytes.get(at) {
        let start = at;
        at += 1;
        match token {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'/' if bytes.get(at) == Some(&b'/') => {
                at += memchr::memchr2(b'\n', b'\r', &bytes[at..]).unwrap_or(bytes.len() - at);
                bytes[start..at].fill(b' ');
                continue;
            }
            b'/' if bytes.get(at) == Some(&b'*') => {
                at += 1;
                at += memchr::memmem::find(&bytes[at..], b"*/").ok_or(INVALID)? + 2;
                bytes[start..at].fill(b' ');
                continue;
            }
            b'"' => loop {
                match bytes.get(at).ok_or(INVALID)? {
                    b'\\' => at += 2,
                    b'"' => {
                        at += 1;
                        break;
                    }
                    _ => at += 1,
                }
            },
            b']' | b'}' => {
                if let Some(index) = comma {
                    bytes[index] = b' ';
                }
            }
            _ => {}
        }
        if last.is_none() && token != b'{' {
            return Err(INVALID);
        }
        // Leave a leading comma for serde_json to reject.
        comma = (token == b',' && !matches!(last, Some(b'[' | b'{' | b','))).then_some(start);
        last = Some(token);
    }
    serde_json::from_slice(bytes).map_err(|_| INVALID)
}

pub(crate) fn read_document<T: DeserializeOwned>(
    root: &Path,
    name: &std::ffi::OsStr,
) -> Result<Option<T>, &'static str> {
    if Path::new(name).file_name() != Some(name) {
        return Err("Choose a configuration file in this folder.");
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let directory = rustix::fs::open(root, flags | OFlags::DIRECTORY, Mode::empty())
        .map_err(|_| "Could not open the project folder.")?;
    let fd = match rustix::fs::openat(&directory, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(_) => return Err("Could not open the configuration as a regular file."),
    };
    let file = File::from(fd);
    if !file
        .metadata()
        .is_ok_and(|info| info.is_file() && info.len() <= MAX_BYTES)
    {
        return Err("Expected a regular configuration file of at most 1 MiB.");
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the configuration file.")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("The configuration file exceeds 1 MiB.");
    }
    project_json(&mut bytes).map(Some)
}

pub(crate) fn read(root: &Path) -> Result<ProjectFile, &'static str> {
    let mut project = read_document::<ProjectFile>(root, "t3.json".as_ref())?.unwrap_or_default();
    for path in &mut project.ignore_repositories {
        if path.as_os_str().is_empty()
            || path.as_os_str().as_encoded_bytes().contains(&0)
            || path
                .components()
                .any(|p| !matches!(p, Component::Normal(_) | Component::CurDir))
        {
            return Err("ignoreRepositories must contain paths relative to the project folder.");
        }
        *path = path
            .components()
            .filter(|c| !matches!(c, Component::CurDir))
            .collect();
    }
    if project.scripts.len() > MAX_SCRIPTS {
        return Err("t3.json allows at most 50 scripts.");
    }
    for script in &mut project.scripts {
        // Only a personal profile may claim a shortcut.
        script.id = None;
        normalize(script)?;
    }
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::{InheritedWorkspace, MAX_BYTES, ThreadEnvMode, inherited_workspace, read};
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn worktree_options_never_escape_the_project_or_run_configuration_commands() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t3.json");
        for invalid in [
            r#"{"iconPath":"../outside.svg"}"#,
            r#"{"worktreeSubmodules":"everything"}"#,
            r#"{"worktreeSubmodules":null}"#,
            r#"{"worktreeLayout":{"create":" "}}"#,
            r#"{"worktreeLayout":["echo hello"]}"#,
            r#"{"worktreeLayout":{"create":"echo hello","remove":null}}"#,
            r#"{"worktreeSparsePatternsPath":"/outside"}"#,
            r#"{"worktreeSparsePatternsPath":"a/../outside"}"#,
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(read(dir.path()).is_err(), "accepted {invalid}");
        }
        fs::write(&path, r#"{"worktreeSubmodules":"top-level","worktreeSparsePatternsPath":".t3/sparse","worktreeLayout":{"create":"touch ran","remove":"touch removed"}}"#).unwrap();
        assert!(read(dir.path()).is_ok());
        assert!(!dir.path().join("ran").exists());
        assert!(!dir.path().join("removed").exists());
    }

    #[test]
    fn local_actions_override_by_name_and_reject_stale_edits() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("t3.json"), r#"{"scripts":[{"name":"Dev","command":"run shared","icon":"debug","runOnSettle":true},{"name":"Test","command":"test"}]}"#).unwrap();
        let shared = read(dir.path()).unwrap().scripts;
        let mut script = shared[0].clone();
        let mut local = Vec::new();
        script.command = "  run personal ".into();
        super::save_script(&mut local, None, script.clone()).unwrap();
        let old = local[0].clone();
        assert_eq!(old.command, "run personal");
        assert!(old.run_on_settle);
        let mut unchanged = old.clone();
        unchanged.id = Some("legacy-dev".into());
        super::save_script(&mut local, Some(&old), unchanged).unwrap();
        assert_eq!(
            local[0], old,
            "a no-op save must preserve an older approval"
        );
        assert!(super::save_script(&mut local, None, script.clone()).is_err());
        script.command = "run newer".into();
        super::save_script(&mut local, Some(&old), script.clone()).unwrap();
        assert!(super::save_script(&mut local, Some(&old), old.clone()).is_err());
        let effective: Vec<_> = super::actions(&local, &shared).collect();
        assert_eq!(effective, [&script, &shared[1]]);
        assert_eq!(read(dir.path()).unwrap().scripts, shared);
    }

    #[test]
    fn manual_preview_allows_only_visible_web_destinations() {
        for url in [
            "javascript:alert(1)",
            "file:///tmp/file",
            "http://",
            "http://[::1",
            "http://localhost:99999",
            "https://%20/",
            "http://a@b",
            "http://a\n.example",
            "http://a\\@b",
            "https://example.org/\u{202e}",
        ] {
            assert!(!super::preview_allowed(url), "{url:?}");
        }
        assert!(super::preview_allowed("http://[::1]:8080/path"));
        assert!(super::preview_allowed(
            "https://dev.example.com/a?hello=%20"
        ));
    }

    #[test]
    fn project_workspace_and_manual_actions_share_one_bounded_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("t3.json");
        assert_eq!(inherited_workspace(root), InheritedWorkspace::BuiltIn);
        for (value, mode) in [
            ("local", ThreadEnvMode::Local),
            ("worktree", ThreadEnvMode::Worktree),
        ] {
            let data = serde_json::json!({
                "defaultThreadEnvMode": value,
                "permissions": "Bypass",
                "worktreeLayout": {"create": "touch ran"},
                "scripts": [{
                    "name": " Manual ", "command": " touch ran ", "icon": "build",
                    "runOnWorktreeCreate": true, "runOnSettle": true,
                    "previewUrl": "http://localhost:3000", "autoOpenPreview": true
                }]
            });
            fs::write(&path, data.to_string()).unwrap();
            assert_eq!(inherited_workspace(root), InheritedWorkspace::File(mode));
            let file = read(root).unwrap();
            assert_eq!(file.scripts[0].name, "Manual");
            assert_eq!(file.scripts[0].command, "touch ran");
            assert!(!root.join("ran").exists());
        }

        for invalid in [
            "{",
            r#"{"defaultThreadEnvMode":null}"#,
            r#"{"defaultThreadEnvMode":"Local"}"#,
            r#"{"defaultThreadEnvMode":{"local":null}}"#,
            r#"{"defaultThreadEnvMode":"local","scripts":[{"command":"touch ran"}]}"#,
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(matches!(
                inherited_workspace(root),
                InheritedWorkspace::Unavailable(_)
            ));
            assert!(read(root).is_err());
        }
        let scripts = vec![serde_json::json!({"name":"Dev","command":"echo hello"}); 51];
        fs::write(&path, serde_json::json!({"scripts":scripts}).to_string()).unwrap();
        assert!(read(root).is_err());
        let mut large = r#"{"defaultThreadEnvMode":"local"}"#.as_bytes().to_vec();
        large.resize(MAX_BYTES as usize + 1, b' ');
        fs::write(&path, large).unwrap();
        assert!(matches!(
            inherited_workspace(root),
            InheritedWorkspace::Unavailable(_)
        ));
    }

    #[test]
    fn project_workspace_accepts_t3_jsonc_without_rewriting_a_command() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let path = root.join("t3.json");
        let data = r#"{
            // Share a checkout.
            "defaultThreadEnvMode": /* "https://example.test" // still a comment */ "local",
            "scripts": [
                {"name": "Dev", "command": "echo \"https://example.test/a,]\" /* text */",},
            ], // trailing
        }"#;
        fs::write(&path, format!("\u{feff}{}", data.replace('\n', "\r\n"))).unwrap();
        let project = read(root).unwrap();
        assert_eq!(project.default_thread_env_mode, Some(ThreadEnvMode::Local));
        assert_eq!(
            project.scripts[0].command,
            r#"echo "https://example.test/a,]" /* text */"#
        );
        for invalid in [
            "{,}",
            "[]",
            r#"{"scripts":[,]}"#,
            r#"{"scripts":[], /* open }"#,
            r#"{"scripts":[], ,}"#,
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(read(root).is_err(), "{invalid}");
        }
    }

    #[test]
    fn bad_action_options_are_rejected_before_any_command_is_offered() {
        let dir = tempfile::tempdir().unwrap();
        for option in [
            r#""runOnWorktreeCreate": "yes""#,
            r#""icon": "unknown""#,
            r#""previewUrl": " ""#,
            r#""async": null"#,
        ] {
            let config =
                format!(r#"{{"scripts":[{{"name":"Start", "command":"touch ran", {option}}}]}}"#);
            fs::write(dir.path().join("t3.json"), config).unwrap();
            assert!(read(dir.path()).is_err(), "accepted {option}");
        }
        assert!(!dir.path().join("ran").exists());
    }

    #[test]
    fn only_regular_files_and_valid_actions_are_offered() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        assert!(read(root).unwrap().scripts.is_empty());
        let content = r#"{"scripts":[{"name":" Build ","command":" cargo build ","runOnWorktreeCreate":true}]}"#;
        fs::write(root.join("source"), content).unwrap();
        let file = root.join("t3.json");
        symlink("source", &file).unwrap();
        assert!(matches!(
            inherited_workspace(root),
            InheritedWorkspace::Unavailable(_)
        ));
        assert!(read(root).is_err());
        fs::remove_file(&file).unwrap();
        fs::write(&file, content).unwrap();
        let alias = root.join("redirected");
        symlink(root, &alias).unwrap();
        assert!(read(&alias).is_err());
        let actions = read(root).unwrap().scripts;
        assert_eq!(
            (&*actions[0].name, &*actions[0].command),
            ("Build", "cargo build")
        );
        for invalid in [
            r#"{"scripts":[["bad","touch ran"]]}"#,
            r#"{"scripts":[{"name":"bad","command":" "}]}"#,
            r#"{"scripts":[{"name":"bad","command":"a\u0000b"}]}"#,
        ] {
            fs::write(&file, invalid).unwrap();
            assert!(read(root).is_err());
        }
    }
}
