//! The script in the Linux archive that adds Globe to the apps of a desktop.

#![allow(clippy::disallowed_methods)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

const ID: &str = "app.globe-ade.globe";

#[test]
fn installing_twice_leaves_one_launcher_that_starts_the_newer_program() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/linux");
    let dir = tempfile::tempdir().expect("folder");
    let (archive, home) = (dir.path().join("archive"), dir.path().join("a %f home"));
    fs::create_dir(&archive).expect("archive folder");
    for name in ["install.sh", &format!("{ID}.desktop")] {
        fs::copy(assets.join(name), archive.join(name)).expect("copy");
    }
    fs::write(archive.join(format!("{ID}.png")), "icon").expect("icon");

    for (version, data) in [("old", "relative"), ("new", "")] {
        fs::write(archive.join("globe"), version).expect("program");
        let status = Command::new("/bin/sh")
            .arg(archive.join("install.sh"))
            .env("HOME", &home)
            .env("XDG_DATA_HOME", data)
            .stdout(Stdio::null())
            .status();
        assert!(status.expect("run").success());
        assert!(!archive.join("relative").exists());
    }

    let program = home.join(".local/bin/globe-ade");
    assert_eq!(fs::read_to_string(&program).expect("program"), "new");
    let permissions = fs::metadata(&program)
        .expect("installed program")
        .permissions();
    assert_ne!(permissions.mode() & 0o100, 0);
    let share = home.join(".local/share");
    let icon = share.join(format!("icons/hicolor/256x256/apps/{ID}.png"));
    assert!(icon.exists());
    let launcher = share.join(format!("applications/{ID}.desktop"));
    let launcher = fs::read_to_string(launcher).expect("launcher");
    let starts: Vec<_> = launcher
        .lines()
        .filter(|l| l.starts_with("Exec="))
        .collect();
    assert_eq!(
        starts,
        [format!(
            "Exec=/usr/bin/env \"{}/a %%f home/.local/bin/globe-ade\"",
            dir.path().display()
        )]
    );
}
