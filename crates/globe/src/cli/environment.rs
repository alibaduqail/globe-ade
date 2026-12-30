use crate::spaces::Settings;
use globe_host::service::{DEFAULT_ENVIRONMENT_NAME, environment_name, set_environment_name};
use std::{ffi::OsString, path::Path, process::ExitCode};

const HELP: &str = "globe environment name [NAME | --reset] [--dry-run] [--json]

globe environment id --project ID|PATH [--json]

Use id to get the sending project's ID for a handoff. The first call saves
a random ID for this project in your profile. It starts no listener.

Show or change the public name of this Globe environment. Use up to 64
characters. Choose a name you are comfortable sharing with connected clients.
--dry-run previews a change without saving it. --reset restores Globe ADE for
direct shares and the computer name for phone access.

Reconnect clients to see a new name. Restart phone access if it is already on.
Changing the name does not start sharing or link another machine.";

fn execute(data: &Path, args: &[OsString], json: bool) -> Result<String, String> {
    let Some((command, flags)) = args.split_first() else {
        return Err(HELP.into());
    };
    if command == "id" {
        let target = match flags {
            [flag, value] if flag == "--project" => value,
            [flag, value, format] if flag == "--project" && format == "--json" => value,
            _ => return Err(HELP.into()),
        };
        let id = super::serve::handoff_id(data, target.to_str().ok_or(HELP)?)?;
        return Ok(if json {
            serde_json::json!({"environmentId":id}).to_string()
        } else {
            id
        });
    }
    if command != "name" {
        return Err(HELP.into());
    }
    let mut change = None;
    let (mut preview, mut format) = (false, false);
    for arg in flags {
        match arg.to_str() {
            Some("--json") if !format => format = true,
            Some("--dry-run") if !preview => preview = true,
            Some("--reset") if change.is_none() => change = Some(None),
            Some(name) if change.is_none() && !name.starts_with('-') => change = Some(Some(name)),
            _ => return Err(HELP.into()),
        }
    }
    let name = match change {
        Some(value) => set_environment_name(data, value, preview)?,
        None if !preview => environment_name(data)?,
        None => return Err(HELP.into()),
    };
    let label = name.as_deref().unwrap_or(DEFAULT_ENVIRONMENT_NAME);
    if json {
        return Ok(
            serde_json::json!({"name":label, "custom":name.is_some(), "dryRun":preview})
                .to_string(),
        );
    }
    Ok(if preview {
        format!("Preview only. The environment would be called {label}.")
    } else if change.is_some() {
        format!(
            "Environment name saved as {label}. Reconnect clients and restart any active phone access to refresh it."
        )
    } else if name.is_some() {
        label.to_owned()
    } else {
        format!("{label} (default). Phone access uses this computer’s name.")
    })
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if args.is_empty()
        || matches!(args, [flag] if flag == "--help" || flag == "-h")
        || matches!(args, [cmd, flag] if (cmd == "name" || cmd == "id") && (flag == "--help" || flag == "-h"))
    {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let json = args.iter().any(|arg| arg == "--json");
    let result = Settings::path()
        .as_deref()
        .and_then(Path::parent)
        .ok_or_else(|| "Could not find the Globe profile.".to_owned())
        .and_then(|data| execute(data, args, json));
    match result {
        Ok(message) => println!("{message}"),
        Err(error) => {
            if json {
                eprintln!("{}", serde_json::json!({"error":error}));
            } else {
                eprintln!("{error}");
            }
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_is_a_private_owner_setting_and_rename_never_edits_project_settings() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("profile");
        let run = |args: &[&str]| {
            let args = args.iter().map(OsString::from).collect::<Vec<_>>();
            execute(&data, &args, false)
        };
        run(&["name", " Test desk ", "--dry-run"]).unwrap();
        for invalid in ["", "   ", "x\nname", "x\u{202e}y", &"x".repeat(65)] {
            assert!(run(&["name", invalid]).is_err());
        }
        assert!(!data.exists());
        run(&["name", " Test desk "]).unwrap();
        assert_eq!(run(&["name"]).unwrap(), "Test desk");
        run(&["name", "--reset"]).unwrap();
        assert!(
            run(&["name"])
                .unwrap()
                .starts_with(DEFAULT_ENVIRONMENT_NAME)
        );
        assert!(!data.join("spaces.json").exists());
        let other = root.path().join("private");
        std::fs::write(&other, "private").unwrap();
        let saved = data.join("environment-name.json");
        std::fs::remove_file(&saved).unwrap();
        std::os::unix::fs::symlink(&other, &saved).unwrap();
        assert!(run(&["name", "rename"]).is_err());
        assert!(saved.is_symlink());
    }
}
