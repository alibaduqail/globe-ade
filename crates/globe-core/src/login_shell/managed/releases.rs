//! Vendor-published metadata and artifacts only. Nothing from a project or
//! user input can choose the download origin, program, archive path or flags.
use super::{CANCELLED, Cli, Result, WRITE};
use crate::process::{Leftovers, Limit, capture};
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const CLAUDE: &str = "https://downloads.claude.ai/claude-code-releases";
const CODEX: &str = "https://github.com/openai/codex/releases/download";
const AGY: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";
const MAX: u64 = 1024 * 1024 * 1024;
const BAD: &str = "The vendor did not publish a valid release and checksum for this Mac.";
const FETCH: &str = "The provider download failed. Check your connection and retry.";
const VERIFY: &str =
    "The download failed its integrity check. Globe kept your existing installation.";
const PACKAGE: &str =
    "The provider package has an unexpected layout. Globe kept your existing installation.";

pub(super) struct Release {
    pub(super) version: String,
    pub(super) target: &'static str,
    pub(super) url: String,
    pub(super) checksum: String,
    pub(super) size: Option<u64>,
}

pub(super) fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.');
    let mut result = [0; 3];
    for part in &mut result {
        let number = parts.next()?;
        if !number.bytes().all(|b| b.is_ascii_digit()) || number.len() > 9 {
            return None;
        }
        *part = number.parse().ok()?;
    }
    parts.next().is_none().then_some(result)
}

fn field<'a>(json: &'a Value, key: &str) -> Result<&'a str> {
    json[key].as_str().ok_or(BAD)
}

fn digest(value: &str, len: usize) -> Result<String> {
    if value.len() != len || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(BAD);
    }
    Ok(value.to_ascii_lowercase())
}

pub(super) fn claude(ver: &str, target: &'static str, data: &Value) -> Result<Release> {
    let asset = &data["platforms"][target];
    if version(ver).is_none() || data["version"] != ver || asset["binary"] != "claude" {
        return Err(BAD);
    }
    let size = asset["size"]
        .as_u64()
        .filter(|n| (1..=MAX).contains(n))
        .ok_or(BAD)?;
    Ok(Release {
        version: ver.to_owned(),
        target,
        url: format!("{CLAUDE}/{ver}/{target}/claude"),
        checksum: digest(field(asset, "checksum")?, 64)?,
        size: Some(size),
    })
}

pub(super) fn codex(ver: &str, target: &'static str, checksums: &str) -> Result<Release> {
    version(ver).ok_or(BAD)?;
    let asset = format!("codex-package-{target}.tar.gz");
    let mut matching = checksums.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let sha = words.next()?;
        (words.next()? == asset && words.next().is_none()).then_some(sha)
    });
    let checksum = digest(matching.next().ok_or(BAD)?, 64)?;
    if matching.next().is_some() {
        return Err(BAD);
    }
    Ok(Release {
        version: ver.to_owned(),
        target,
        url: format!("{CODEX}/rust-v{ver}/{asset}"),
        checksum,
        size: None,
    })
}

pub(super) fn antigravity(data: &Value, target: &'static str) -> Result<Release> {
    let ver = field(data, "version")?;
    version(ver).ok_or(BAD)?;
    let url = field(data, "url")?;
    let suffix = match target {
        "darwin_arm64" => "/darwin-arm/cli_mac_arm64.tar.gz",
        "darwin_amd64" => "/darwin-x64/cli_mac_x64.tar.gz",
        _ => return Err(BAD),
    };
    let build = url
        .strip_prefix(&format!(
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/{ver}-"
        ))
        .and_then(|s| s.strip_suffix(suffix))
        .ok_or(BAD)?;
    if build.is_empty() || !build.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BAD);
    }
    Ok(Release {
        version: ver.to_owned(),
        target,
        url: url.to_owned(),
        checksum: digest(field(data, "sha512")?, 128)?,
        size: None,
    })
}

pub(super) fn latest(cli: Cli, cancel: &AtomicBool) -> Result<Release> {
    let arm = cfg!(target_arch = "aarch64");
    let metadata = |url: &str| fetch(url, None, cancel);
    let json = |url: &str| serde_json::from_slice::<Value>(&metadata(url)?).map_err(|_| BAD);
    match cli {
        Cli::Claude => {
            let target = if arm { "darwin-arm64" } else { "darwin-x64" };
            let bytes = metadata(&format!("{CLAUDE}/latest"))?;
            let ver = std::str::from_utf8(&bytes).map_err(|_| BAD)?.trim();
            version(ver).ok_or(BAD)?;
            claude(
                ver,
                target,
                &json(&format!("{CLAUDE}/{ver}/manifest.json"))?,
            )
        }
        Cli::Codex => {
            let target = if arm {
                "aarch64-apple-darwin"
            } else {
                "x86_64-apple-darwin"
            };
            let meta = json("https://registry.npmjs.org/@openai/codex/latest")?;
            if field(&meta, "name")? != "@openai/codex" {
                return Err(BAD);
            }
            let ver = field(&meta, "version")?;
            version(ver).ok_or(BAD)?;
            let bytes = metadata(&format!("{CODEX}/rust-v{ver}/codex-package_SHA256SUMS"))?;
            codex(ver, target, std::str::from_utf8(&bytes).map_err(|_| BAD)?)
        }
        Cli::Antigravity => {
            let target = if arm { "darwin_arm64" } else { "darwin_amd64" };
            antigravity(&json(&format!("{AGY}/{target}.json"))?, target)
        }
    }
}

fn sys(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

fn run(
    command: &mut Command,
    limit: u64,
    cancel: &AtomicBool,
    error: &'static str,
) -> Result<Vec<u8>> {
    let result = capture(
        command,
        Duration::from_secs(limit),
        Limit::Complete(2 * 1024 * 1024),
        Leftovers::Stop,
        |_| cancel.load(Ordering::Relaxed),
    );
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED);
    }
    let output = result.map_err(|_| error)?;
    if !output.status.success() {
        return Err(error);
    }
    Ok(output.stdout)
}

fn fetch(
    url: &str,
    destination: Option<&tempfile::NamedTempFile>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    let mut curl = sys("/usr/bin/curl");
    curl.args([
        "-q",
        "--fail",
        "--silent",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "15",
        "--max-redirs",
        "5",
        "--max-filesize",
    ])
    .arg(
        if destination.is_some() {
            MAX
        } else {
            2 * 1024 * 1024
        }
        .to_string(),
    )
    .args(["--url", url]);
    if let Some(file) = destination {
        curl.stdout(file.reopen().map_err(|_| WRITE)?);
    }
    run(
        &mut curl,
        if destination.is_some() { 900 } else { 30 },
        cancel,
        FETCH,
    )
}

pub(super) fn download(
    release: &Release,
    file: &tempfile::NamedTempFile,
    cancel: &AtomicBool,
) -> Result<()> {
    fetch(&release.url, Some(file), cancel).map(drop)
}

fn verify<H: Digest>(path: &Path, info: &Release, cancel: &AtomicBool) -> Result<()> {
    let mut input = File::open(path).map_err(|_| WRITE)?;
    let size = input.metadata().map_err(|_| WRITE)?.len();
    if size == 0 || size > MAX || info.size.is_some_and(|n| size != n) {
        return Err(VERIFY);
    }
    let mut hash = H::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        let n = input.read(&mut buffer).map_err(|_| WRITE)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let actual = hash.finalize();
    if actual
        .as_slice()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        != info.checksum
    {
        return Err(VERIFY);
    }
    Ok(())
}

fn tar_entries(path: &Path, cancel: &AtomicBool) -> Result<()> {
    let list = |flag: &str| {
        let mut tar = sys("/usr/bin/tar");
        tar.arg(flag).arg(path);
        let bytes = run(&mut tar, 180, cancel, PACKAGE)?;
        String::from_utf8(bytes).map_err(|_| PACKAGE)
    };
    let names = list("-tzf")?;
    let details = list("-tvzf")?;
    let count = names.lines().count();
    if count == 0
        || count > 10_000
        || count != details.lines().count()
        || details.lines().any(|line| !line.starts_with(['-', 'd']))
        || names.lines().any(|entry| {
            let path = entry.strip_suffix('/').unwrap_or(entry);
            path.contains(['\\', ':'])
                || path.chars().any(char::is_control)
                || path.split('/').any(|part| matches!(part, "" | ".." | "."))
        })
    {
        return Err(PACKAGE);
    }
    Ok(())
}

impl Release {
    pub(super) fn stage(
        &self,
        cli: Cli,
        payload: &Path,
        stage: &Path,
        cancel: &AtomicBool,
    ) -> Result<()> {
        if cli == Cli::Antigravity {
            verify::<Sha512>(payload, self, cancel)?;
        } else {
            verify::<Sha256>(payload, self, cancel)?;
        }
        let bin = stage.join("bin");
        fs::create_dir(&bin).map_err(|_| WRITE)?;
        let executable = bin.join(cli.command());
        match cli {
            Cli::Claude => {
                fs::copy(payload, &executable).map_err(|_| WRITE)?;
            }
            Cli::Antigravity => {
                let file = tempfile::NamedTempFile::new_in(&bin).map_err(|_| WRITE)?;
                let mut tar = sys("/usr/bin/tar");
                tar.arg("-xOzf")
                    .arg(payload)
                    .arg("antigravity")
                    .stdout(file.reopen().map_err(|_| WRITE)?);
                run(&mut tar, 180, cancel, PACKAGE)?;
                file.persist_noclobber(&executable).map_err(|_| WRITE)?;
            }
            Cli::Codex => {
                tar_entries(payload, cancel)?;
                let mut tar = sys("/usr/bin/tar");
                tar.arg("-xzf")
                    .arg(payload)
                    .arg("-C")
                    .arg(stage)
                    .env("COPYFILE_DISABLE", "1");
                run(&mut tar, 180, cancel, PACKAGE)?;
                let metadata = stage.join("codex-package.json");
                if !metadata
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= 128 * 1024)
                {
                    return Err(PACKAGE);
                }
                let manifest: Value =
                    serde_json::from_slice(&fs::read(metadata).map_err(|_| PACKAGE)?)
                        .map_err(|_| PACKAGE)?;
                if manifest["layoutVersion"] != 1
                    || manifest["version"] != self.version
                    || manifest["target"] != self.target
                    || manifest["entrypoint"] != "bin/codex"
                {
                    return Err(PACKAGE);
                }
                for file in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"] {
                    let path = stage.join(file);
                    if !path.symlink_metadata().is_ok_and(|m| {
                        m.is_file() && m.len() > 0 && m.permissions().mode() & 0o111 != 0
                    }) {
                        return Err(PACKAGE);
                    }
                }
            }
        }
        let file = File::open(&executable).map_err(|_| PACKAGE)?;
        let metadata = executable.symlink_metadata().map_err(|_| PACKAGE)?;
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX {
            return Err(PACKAGE);
        }
        let mut permissions = metadata.permissions();
        permissions.set_mode(0o700);
        file.set_permissions(permissions).map_err(|_| WRITE)?;
        file.sync_all().map_err(|_| WRITE)
    }
}
