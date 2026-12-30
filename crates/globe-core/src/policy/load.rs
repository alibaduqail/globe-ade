use super::{Document, Policy, Result, Value};
use crate::process::{self, Leftovers, Limit};
use rustix::fs::{Mode, OFlags};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const MAX: u64 = 1024 * 1024;
const BAD: &str = "Invalid policy. Use schemaVersion 1 and supported keys only. Run globe policy settings for the native list.";
#[cfg(target_os = "macos")]
const FILE: &str = "/Library/Application Support/T3Code/policy.json";
#[cfg(not(target_os = "macos"))]
const FILE: &str = "/etc/t3code/policy.json";
#[cfg(target_os = "macos")]
const PROFILE: Option<&str> = Some("/Library/Managed Preferences/com.t3tools.t3code.plist");
#[cfg(not(target_os = "macos"))]
const PROFILE: Option<&str> = None;

impl Policy {
    pub(super) fn installed() -> Result<Self> {
        Self::discover(Path::new(FILE), PROFILE.map(Path::new))
    }

    pub(super) fn discover(file: &Path, profile: Option<&Path>) -> Result<Self> {
        let json = open(file)?;
        let native = profile.map(open).transpose()?.flatten();
        match (json, native) {
            (None, None) => Ok(Self::default()),
            (Some(_), Some(_)) => Err(
                "Both managed preferences and a T3 Code policy file are installed. Keep only one."
                    .into(),
            ),
            (Some(f), None) => Self::read(file, f, false),
            (None, Some(f)) => Self::read(profile.ok_or(BAD)?, f, true),
        }
    }

    pub fn check_file(path: &Path) -> Result<Self> {
        let file = open(path)?.ok_or("Policy file not found.")?;
        let plist = path.extension().is_some_and(|s| s == "plist");
        Self::read(path, file, plist)
    }

    fn read(path: &Path, file: File, plist: bool) -> Result<Self> {
        let bytes = if plist {
            if !cfg!(target_os = "macos") {
                return Err("Managed preference plists require macOS.".into());
            }
            let mut command = Command::new("/usr/bin/plutil");
            command
                .env_clear()
                .current_dir("/")
                .args(["-convert", "json", "-o", "-", "-"])
                .stdin(Stdio::from(file))
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let converted = process::capture(
                &mut command,
                Duration::from_secs(6),
                Limit::Complete(MAX as usize),
                Leftovers::Stop,
                |_| false,
            )
            .map_err(|_| "Could not convert the managed preferences plist.")?;
            if !converted.status.success() {
                return Err("Could not read the managed preferences plist.".into());
            }
            converted.stdout
        } else {
            let mut bytes = Vec::new();
            file.take(MAX + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "Could not read the policy file.")?;
            if bytes.len() > MAX as usize {
                return Err("Use a regular policy file up to 1 MB.".into());
            }
            bytes
        };
        let mut raw = crate::strict_json::parse(&bytes)
            .map_err(|_| "Invalid policy data. Use JSON without nulls or duplicate keys.")?;
        if plist {
            raw = unwrap_profile(raw)?;
        }
        if raw.get("remote").is_some() {
            return Err("This version of Globe cannot verify signed remote policies. Install a local policy instead.".into());
        }
        let bytes = serde_json::to_vec(&raw).map_err(|_| BAD)?;
        let document: Document = serde_json::from_value(raw).map_err(|_| BAD)?;
        document.validate()?;
        let digest = Sha256::digest(&bytes);
        let fingerprint = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self {
            document,
            source: Some(path.into()),
            fingerprint: Some(fingerprint),
        })
    }
}

fn open(path: &Path) -> Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(_) => {
            return Err(
                "The policy cannot be read. Check permissions and avoid symbolic links.".into(),
            );
        }
    };
    let metadata = file
        .metadata()
        .map_err(|_| "The policy file cannot be inspected.")?;
    if !metadata.is_file() || metadata.len() > MAX {
        return Err("Use a regular policy file up to 1 MB.".into());
    }
    if path == Path::new(FILE) || PROFILE.is_some_and(|p| path == Path::new(p)) {
        let admin_group = metadata.gid() == 0 || cfg!(target_os = "macos") && metadata.gid() == 80;
        if metadata.uid() != 0
            || metadata.mode() & 0o002 != 0
            || !admin_group && metadata.mode() & 0o020 != 0
        {
            return Err(
                "Installed policies must be owned by root and writable only by administrators."
                    .into(),
            );
        }
    }
    Ok(Some(file))
}

fn unwrap_profile(mut raw: Value) -> Result<Value> {
    fn strip(value: &mut Value) -> Result<()> {
        value
            .as_object_mut()
            .ok_or(BAD)?
            .retain(|key, _| !key.starts_with("Payload") && !key.starts_with('_'));
        Ok(())
    }
    strip(&mut raw)?;
    if raw.get("Forced").is_some() {
        if raw.as_object().is_none_or(|m| m.len() != 1)
            || raw["Forced"].as_array().is_none_or(|a| a.len() != 1)
            || raw["Forced"][0].as_object().is_none_or(|entry| {
                entry.len() != 1 || !entry.contains_key("mcx_preference_settings")
            })
        {
            return Err("The managed profile must contain a single policy.".into());
        }
        raw = raw["Forced"][0]["mcx_preference_settings"].take();
        strip(&mut raw)?;
    }
    Ok(raw)
}
