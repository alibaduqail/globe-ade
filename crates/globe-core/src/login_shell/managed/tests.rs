use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use tempfile::tempdir;

fn release(version: &str, bytes: &[u8]) -> Release {
    Release {
        version: version.to_owned(),
        target: "darwin-arm64",
        url: "https://downloads.claude.ai/claude-code-releases/example".into(),
        checksum: Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        size: Some(bytes.len() as u64),
    }
}

#[test]
fn manifest_selection_is_platform_specific_and_rejects_untrusted_sources() {
    let sha = "a".repeat(64);
    let json = serde_json::json!({"version":"2.1.358","platforms":{"darwin-arm64":{"binary":"claude","checksum":sha,"size":42}}});
    let release = releases::claude("2.1.358", "darwin-arm64", &json).unwrap();
    assert_eq!(
        release.url,
        "https://downloads.claude.ai/claude-code-releases/2.1.358/darwin-arm64/claude"
    );
    assert_eq!(release.size, Some(42));
    assert!(releases::claude("2.1.359", "darwin-arm64", &json).is_err());
    assert!(releases::claude("2.1.358", "darwin-x64", &json).is_err());
    let checksums = format!(
        "{sha}  codex-app-server-package-aarch64-apple-darwin.tar.gz\n{sha}  codex-package-aarch64-apple-darwin.tar.gz\n"
    );
    let release = releases::codex("0.180.0", "aarch64-apple-darwin", &checksums).unwrap();
    assert_eq!(
        release.url,
        "https://github.com/openai/codex/releases/download/rust-v0.180.0/codex-package-aarch64-apple-darwin.tar.gz"
    );
    assert!(releases::codex("0.180.0", "x86_64-apple-darwin", &checksums).is_err());
    assert!(releases::codex("0.180.0/../../bad", "aarch64-apple-darwin", &checksums).is_err());
    let mut agy = serde_json::json!({
        "version":"1.6.4",
        "url":"https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.4-4620199824064512/darwin-arm/cli_mac_arm64.tar.gz",
        "sha512":"1".repeat(128)
    });
    assert!(releases::antigravity(&agy, "darwin_arm64").is_ok());
    agy["url"] = "https://storage.googleapis.com/other-owner/payload.tar.gz".into();
    assert!(releases::antigravity(&agy, "darwin_arm64").is_err());
}

#[test]
fn codex_requires_a_verified_package_and_rejects_archive_links() {
    let home = tempdir().unwrap();
    let package = tempdir().unwrap();
    let target = "aarch64-apple-darwin";
    let version = "0.180.0";
    let bin = package.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(package.path().join("codex-path")).unwrap();
    let manifest = serde_json::json!({"version":version,"target":target,"layoutVersion":1,"entrypoint":"bin/codex"});
    fs::write(
        package.path().join("codex-package.json"),
        manifest.to_string(),
    )
    .unwrap();
    for path in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"] {
        let p = package.path().join(path);
        globe_testing::script(&p, "fixture");
    }
    let archive = home.path().join("fixture.tar.gz");
    let install = || {
        let status = std::process::Command::new("/usr/bin/tar")
            .current_dir(package.path())
            .env_clear()
            .env("COPYFILE_DISABLE", "1")
            .arg("-czf")
            .arg(&archive)
            .args(["codex-package.json", "bin", "codex-path"])
            .status()
            .unwrap();
        assert!(status.success());
        let mut info = release(version, &fs::read(&archive).unwrap());
        info.target = target;
        let store = Store::new(home.path(), Cli::Codex);
        store.install(&info, &AtomicBool::new(false), |path| {
            fs::copy(&archive, path.path()).map(drop).map_err(|_| WRITE)
        })
    };
    std::os::unix::fs::symlink("../codex-path/rg", bin.join("link")).unwrap();
    assert!(install().is_err());
    fs::remove_file(bin.join("link")).unwrap();
    install().unwrap();
    assert_eq!(
        fs::read(Store::new(home.path(), Cli::Codex).program()).unwrap(),
        b"fixture"
    );
}

#[test]
fn activating_a_verified_update_is_atomic_and_a_failed_one_preserves_rollback() {
    let home = tempdir().unwrap();
    let store = Store::new(home.path(), Cli::Claude);
    let never = AtomicBool::new(false);
    let install = |version: &str, actual: &[u8]| {
        let info = release(version, b"approved");
        store.install(&info, &never, |file| {
            fs::write(file.path(), actual).map_err(|_| WRITE)
        })
    };
    install("1.2.3", b"approved").unwrap();
    assert_eq!(fs::read(store.program()).unwrap(), b"approved");
    assert!(install("2.0.0", b"tampered").is_err());
    assert_eq!(store.version("active").as_deref(), Some("1.2.3"));
    assert!(store.version("previous").is_none());
    install("2.0.0", b"approved").unwrap();
    assert_eq!(store.version("active").as_deref(), Some("2.0.0"));
    assert_eq!(store.version("previous").as_deref(), Some("1.2.3"));
    assert!(install("3.0.0", b"broken").is_err());
    assert!(install("1.0.0", b"approved").is_err());
    store.rollback().unwrap();
    assert_eq!(store.version("active").as_deref(), Some("1.2.3"));
    assert_eq!(store.version("previous").as_deref(), Some("2.0.0"));
    assert_eq!(
        store.install(
            &release("2.0.0", b"approved"),
            &AtomicBool::new(true),
            |_| unreachable!()
        ),
        Err(CANCELLED)
    );
    assert_eq!(store.version("active").as_deref(), Some("1.2.3"));
    assert!(fs::read_dir(&store.root).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".staging")
    }));
}

#[test]
fn cancelling_download_or_redirecting_the_install_root_leaves_the_machine_untouched() {
    let home = tempdir().unwrap();
    let store = Store::new(home.path(), Cli::Claude);
    let stop = AtomicBool::new(false);
    let candidate = release("1.2.3", b"approved");
    let result = store.install(&candidate, &stop, |file| {
        fs::write(file.path(), b"approved").unwrap();
        stop.store(true, Ordering::Relaxed);
        Ok(())
    });
    assert!(result.is_err());
    assert!(!store.program().exists());
    let elsewhere = tempdir().unwrap();
    let other = tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), other.path().join(".local")).unwrap();
    let redirected = Store::new(other.path(), Cli::Claude);
    let result = redirected.install(&candidate, &AtomicBool::new(false), |_| {
        panic!("must reject before downloading")
    });
    assert!(result.is_err());
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}
