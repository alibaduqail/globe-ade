use super::Mode;
use crate::saved_file;
use globe_core::{portable::shareable_text, workspace_files::open_root};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
};

pub const DEFAULT_ENVIRONMENT_NAME: &str = "Globe ADE";
const NAME_FILE: &str = "environment-name.json";

pub fn validate_environment_name(name: &str) -> Result<String, String> {
    if name.trim().is_empty()
        || name.trim().encode_utf16().count() > 64
        || name.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{2028}' | '\u{2029}' | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{061c}' | '\u{feff}')
        })
    {
        return Err("Use a single visible name of 1 to 64 characters, or --reset.".into());
    }
    Ok(name.trim().to_owned())
}

pub fn environment_name(data: &Path) -> Result<Option<String>, String> {
    let saved: Option<String> = saved_file::read_private(data, NAME_FILE, 512)
        .map_err(|_| "Cannot verify the private Globe environment name file.")?;
    saved.as_deref().map(validate_environment_name).transpose()
}

pub fn save_environment_name(
    data: &Path,
    expected: Option<&str>,
    next: Option<&str>,
) -> Result<(), String> {
    const SAVE: &str = "Could not save the Globe environment name.";
    const CHANGED: &str = "The environment name changed or is being edited. Read it again.";
    let name = next.map(validate_environment_name).transpose()?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data)
        .map_err(|_| SAVE)?;
    // The CLI and host replace the name file, so lock the stable parent directory.
    let directory = open_root(data).map_err(|_| SAVE)?;
    let before = directory.metadata().map_err(|_| SAVE)?;
    let _lock = saved_file::ProfileLock::acquire(directory).map_err(|_| CHANGED)?;
    if environment_name(data)?.as_deref() != expected {
        return Err(CHANGED.into());
    }
    let file = saved_file::prepare(data, |out| Ok(serde_json::to_writer(out, &name)?))
        .map_err(|_| SAVE)?;
    file.as_file().sync_all().map_err(|_| SAVE)?;
    let now = std::fs::symlink_metadata(data).map_err(|_| SAVE)?;
    if (before.dev(), before.ino()) != (now.dev(), now.ino())
        || environment_name(data)?.as_deref() != expected
    {
        return Err(CHANGED.into());
    }
    file.persist(data.join(NAME_FILE)).map_err(|_| SAVE)?;
    Ok(())
}

pub(super) fn public_name(name: &str) -> bool {
    shareable_text(name) && !name.contains("://")
}

pub fn platform() -> (&'static str, &'static str) {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        name => name,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        name => name,
    };
    (os, arch)
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Preferences {
    default_thread_env_mode: Option<Mode>,
}

pub(super) fn workspace(data: &Path) -> Result<Option<Mode>, String> {
    let settings: Preferences = saved_file::read_private(data, "spaces.json", 16 << 20)
        .map_err(|_| "Cannot verify the private Globe environment preferences.")?;
    Ok(settings.default_thread_env_mode)
}

pub(super) fn candidate(bytes: &[u8]) -> io::Result<Option<Mode>> {
    Ok(serde_json::from_slice::<Preferences>(bytes)?.default_thread_env_mode)
}

fn descriptor(data: &Path) -> Result<(Value, Option<String>), String> {
    let name = environment_name(data)?;
    let redacted = name.as_deref().is_some_and(|s| !public_name(s));
    let visible = name.filter(|_| !redacted);
    let (os, arch) = platform();
    let result = json!({
        "environmentId":"local",
        "label":visible.as_deref().unwrap_or(DEFAULT_ENVIRONMENT_NAME),
        "nameRedacted":redacted,
        "platform":{"os":os,"arch":arch},
        "serverVersion":env!("CARGO_PKG_VERSION"),
        "capabilities":{"peerForwarding":false,"machinePressure":false}
    });
    Ok((result, visible))
}

pub(super) fn read(data: &Path, groups: bool) -> Result<Value, String> {
    let (mut result, name) = descriptor(data)?;
    result["preferences"] = json!({
        "environmentName":name.unwrap_or_default(),
        "defaultThreadEnvMode":workspace(data)?,
        "newWorktreesStartFromOrigin":false,
        "threadGroupsEnabled":groups
    });
    result["unsupportedPreferences"] = json!([
        "enableProviderUpdateChecks",
        "backgroundActivity",
        "sourceControlWritingStyle"
    ]);
    let disk = rustix::fs::statvfs(data)
        .ok()
        .and_then(|fs| fs.f_bavail.checked_mul(fs.f_frsize))
        .map(|bytes| (bytes as f64 / 1e8).round() / 10.0);
    result["machine"] = json!({
        "cpuCount":std::thread::available_parallelism().ok(),
        "cpuUsedPercent":null,
        "diskFreeGb":disk
    });
    Ok(result)
}

pub(super) fn links(data: &Path, project: &str, plan: bool) -> Result<Value, String> {
    let (mut local, _) = descriptor(data)?;
    local["projectId"] = json!(project);
    local["interactionMode"] = json!(if plan { "plan" } else { "default" });
    Ok(json!({
        "environmentId":"local",
        "self":local,
        "links":[],
        "notListed":"Use t3_environment_link with the exact name of an enabled, signed-in project MCP server. Access requires desktop approval and ends with this turn. Desktop connections alone grant no access."
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::fs::symlink};

    fn private_profile() -> tempfile::TempDir {
        let profile = tempfile::tempdir().unwrap();
        rustix::fs::chmod(profile.path(), rustix::fs::Mode::RWXU).unwrap();
        profile
    }

    fn save(root: &Path, file: &str, value: Value) {
        let mut tmp = tempfile::NamedTempFile::new_in(root).unwrap();
        write!(tmp, "{value}").unwrap();
        tmp.persist(root.join(file)).unwrap();
    }

    #[test]
    fn environment_name_rejects_a_stale_update_and_keeps_the_cli_choice() {
        let profile = private_profile();
        let data = profile.path();
        save_environment_name(data, None, Some("Desktop")).unwrap();
        save_environment_name(data, Some("Desktop"), Some("Office")).unwrap();
        assert!(save_environment_name(data, Some("Desktop"), None).is_err());
        assert_eq!(
            read(data, false).unwrap()["preferences"]["environmentName"],
            "Office"
        );
        let lock = open_root(data).unwrap();
        lock.try_lock().unwrap();
        assert!(save_environment_name(data, Some("Office"), Some("Other")).is_err());
        drop(lock);
        assert_eq!(environment_name(data).unwrap().as_deref(), Some("Office"));
        save_environment_name(data, Some("Office"), None).unwrap();
        assert_eq!(
            read(data, false).unwrap()["label"],
            DEFAULT_ENVIRONMENT_NAME
        );
        assert!(!data.join("spaces.json").exists());
    }

    #[test]
    fn read_only_reports_public_host_preferences_and_live_thread_groups() {
        let profile = private_profile();
        let data = profile.path();
        save(data, "environment-name.json", json!("  Build Mac  "));
        save(
            data,
            "spaces.json",
            json!({
                "defaultThreadEnvMode":"local", "threadGroupsEnabled":false,
                "projects":[{"profile":{"defaultThreadEnvMode":"worktree",
                    "environment":{"variables":"TOKEN=private"}}}],
                "server_routes":{"private":"https://private.example"},
                "local_agents":[{"env":{"PRIVATE":"private"}}]
            }),
        );
        let result = read(data, true).unwrap();
        assert_eq!(result["environmentId"], "local");
        assert_eq!(result["label"], "Build Mac");
        assert_eq!(
            result["preferences"],
            json!({
                "environmentName":"Build Mac", "defaultThreadEnvMode":"local",
                "newWorktreesStartFromOrigin":false, "threadGroupsEnabled":true
            })
        );
        assert!(!result.to_string().contains("private"));
        assert_eq!(result["serverVersion"], env!("CARGO_PKG_VERSION"));
        assert!(!result["platform"]["os"].as_str().unwrap().is_empty());
        assert!(!result["platform"]["arch"].as_str().unwrap().is_empty());
    }

    #[test]
    fn sensitive_labels_are_withheld_from_agents_without_resetting_the_saved_name() {
        let profile = private_profile();
        let data = profile.path();
        let label = "https://private.example/path?token=hidden";
        save(data, "environment-name.json", json!(label));
        let result = read(data, false).unwrap();
        assert!(!result.to_string().contains("hidden"));
        assert_eq!(result["label"], "Globe ADE");
        assert_eq!(result["nameRedacted"], true);
        assert_eq!(environment_name(data).unwrap().as_deref(), Some(label));
    }

    #[test]
    fn unverified_files_and_malformed_preferences_never_reach_an_agent() {
        let profile = private_profile();
        let data = profile.path();
        save(data, "unrelated", json!("private"));
        symlink("unrelated", data.join("environment-name.json")).unwrap();
        let error = read(data, false).unwrap_err();
        assert!(!error.contains("unrelated"));
        assert!(!error.contains(data.to_str().unwrap()));
        save(data, "environment-name.json", Value::Null);
        for mode in [json!("hidden-value"), json!({"local":null})] {
            save(data, "spaces.json", json!({"defaultThreadEnvMode":mode}));
            let error = read(data, false).unwrap_err();
            assert!(!error.contains("hidden-value"));
        }
    }

    #[test]
    fn missing_preferences_do_not_claim_a_workspace_override_or_machine_pressure() {
        let profile = private_profile();
        let result = read(profile.path(), false).unwrap();
        assert_eq!(result["label"], "Globe ADE");
        assert_eq!(result["preferences"]["environmentName"], "");
        assert!(result["preferences"]["defaultThreadEnvMode"].is_null());
        assert!(result["machine"]["cpuCount"].as_u64().unwrap() > 0);
        assert!(result["machine"]["diskFreeGb"].as_f64().unwrap() >= 0.0);
        assert!(result["machine"]["pressure"].is_null());
        assert_eq!(result["capabilities"]["peerForwarding"], false);
        assert_eq!(result["capabilities"]["machinePressure"], false);
    }

    #[test]
    fn a_saved_desktop_route_grants_no_peer_access_to_an_agent() {
        let profile = private_profile();
        let data = profile.path();
        save(data, "environment-name.json", json!("Laptop"));
        save(
            data,
            "spaces.json",
            json!({"server_routes":{"private":["https://private.example"]}}),
        );
        let result = links(data, "current-project", true).unwrap();
        assert_eq!(result["environmentId"], "local");
        assert_eq!(result["self"]["label"], "Laptop");
        assert_eq!(result["self"]["projectId"], "current-project");
        assert_eq!(result["self"]["interactionMode"], "plan");
        assert_eq!(result["self"]["capabilities"]["peerForwarding"], false);
        assert_eq!(result["links"], json!([]));
        assert!(!result["notListed"].as_str().unwrap().is_empty());
        assert!(!result.to_string().contains("private"));
        save(data, "environment-name.json", json!("API_KEY=hidden"));
        let again = links(data, "current-project", false).unwrap();
        assert!(!again.to_string().contains("hidden"));
        assert_eq!(again["self"]["interactionMode"], "default");
    }
}
