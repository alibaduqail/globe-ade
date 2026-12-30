use super::*;

fn manager(root: &Path, system: System) -> Manager {
    Manager {
        system,
        unit: root.join("unit/agent"),
        controller: root.join("controller"),
        program: PathBuf::from(
            "/Applications/Globe & 50% $Dev \"edition\".app/Contents/MacOS/globe",
        ),
        profile: PathBuf::from("/Users/Test User/Globe ADE/spaces.json"),
    }
}

#[test]
fn definitions_keep_each_argument_literal_and_launch_only_the_local_host() {
    let root = tempfile::tempdir().expect("scratch");
    for system in [System::Launchd(501), System::Systemd] {
        let mut service = manager(root.path(), system);
        let unit = service.definition().expect("definition");
        match system {
            System::Launchd(_) => {
                assert!(unit.contains("<key>Label</key><string>app.globe-ade.host</string>"));
                assert!(unit.contains("<string>/Applications/Globe &amp; 50% $Dev &quot;edition&quot;.app/Contents/MacOS/globe</string>"));
                assert!(unit.contains("<string>service</string><string>run</string><string>/Users/Test User/Globe ADE/spaces.json</string>"));
                assert!(unit.contains("<key>KeepAlive</key><true/>"));
            }
            System::Systemd => {
                assert!(unit.contains(r#"ExecStart="/Applications/Globe & 50%% $$Dev \"edition\".app/Contents/MacOS/globe" service run "/Users/Test User/Globe ADE/spaces.json""#));
                assert!(unit.contains("WantedBy=default.target"));
                assert!(unit.contains("UMask=0077"));
            }
        }
        assert!(!unit.contains("serve --"));
        assert!(!unit.contains("token"));
        service.program = PathBuf::from("/opt/bin/globe\nExecStart=/tmp/example");
        assert!(service.definition().is_err());
        service.program = PathBuf::from("relative/globe");
        assert!(service.definition().is_err());
    }
}

use globe_testing::script;
use std::{fs, os::unix::fs::PermissionsExt};

fn emulate(root: &Path, system: System) -> Manager {
    let service = manager(root, system);
    script(
        &service.controller,
        &format!(
            r#"#!/bin/sh
set -eu
log='{}/calls'
active='{}/active'
path='{}'
echo "$*" >> "$log"
case "$*" in
  'print gui/501/app.globe-ade.host')
      [ -s "$active" ] || exit 113
      printf 'gui/501/app.globe-ade.host = {{\n\tpath = %s\n\tstate = running\n}}\n' "$path";;
  'enable gui/501/app.globe-ade.host'|'--user daemon-reload') :;;
  'bootstrap gui/501 '*|'--user enable --now globe-ade.service'|'--user start globe-ade.service'|'--user restart globe-ade.service')
      [ ! -e "$active.fail" ] || exit 4
      if [ -d "$active.disabled" ] && [ "$*" = '--user enable --now globe-ade.service' ]; then rmdir "$active.disabled"; fi
      [ -f "$path" ] && echo up > "$active";;
  'bootout gui/501/app.globe-ade.host'|'--user stop globe-ade.service'|'--user disable --now globe-ade.service')
      : > "$active";;
  '--user show '*)
      if [ -f "$path" ]; then
          printf 'LoadState=loaded\nFragmentPath=%s\n' "$path"
          if [ -d "$active.disabled" ]; then echo UnitFileState=disabled; else echo UnitFileState=enabled; fi
          if [ -s "$active" ]; then echo ActiveState=active; else echo ActiveState=inactive; fi
      else echo LoadState=not-found; fi;;
  *) exit 93;;
esac
"#,
            root.display(),
            root.display(),
            service.unit.display()
        ),
    );
    service
}

#[test]
fn lifecycle_is_per_user_idempotent_and_never_takes_over_active_work() {
    for platform in [System::Launchd(501), System::Systemd] {
        let root = tempfile::tempdir().expect("profile");
        let service = emulate(root.path(), platform);
        let apply = |action| service.apply(action, || Ok(())).expect("manager").state;
        assert_eq!(apply(Action::Status), State::Missing);
        assert!(!service.unit.exists());
        assert_eq!(apply(Action::Install), State::Running);
        assert_eq!(
            service
                .unit
                .metadata()
                .expect("installed")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(apply(Action::Install), State::Running);
        assert_eq!(apply(Action::Start), State::Running);
        for operation in [Action::Stop, Action::Restart, Action::Uninstall] {
            let denied = service
                .apply(operation, || Err("Active work".into()))
                .expect_err("guard");
            assert_eq!(denied, "Active work");
            assert_eq!(apply(Action::Status), State::Running);
        }
        let calls = fs::read_to_string(root.path().join("calls")).expect("commands");
        assert_eq!(
            calls
                .lines()
                .filter(|l| l.starts_with("bootstrap ") || l.contains("enable --now"))
                .count(),
            1
        );
        assert_eq!(apply(Action::Stop), State::Stopped);
        assert_eq!(apply(Action::Stop), State::Stopped);
        assert_eq!(apply(Action::Start), State::Running);
        assert_eq!(apply(Action::Restart), State::Running);
        assert_eq!(apply(Action::Uninstall), State::Missing);
        assert_eq!(apply(Action::Uninstall), State::Missing);
        assert!(!service.unit.exists());
    }
}

#[test]
fn systemd_login_startup_can_be_repaired_without_restarting_an_active_host() {
    let root = tempfile::tempdir().expect("profile");
    let service = emulate(root.path(), System::Systemd);
    let apply = |action| {
        service
            .apply(action, || Err("Active work".into()))
            .expect("non-disruptive operation")
    };
    assert!(!apply(Action::Install).startup_disabled);
    fs::create_dir(root.path().join("active.disabled")).expect("disabled outside Globe");
    let status = apply(Action::Status);
    assert!(status.startup_disabled);
    assert_eq!(status.state, State::Running);
    assert!(!apply(Action::Install).startup_disabled);
    assert!(
        !fs::read_to_string(root.path().join("calls"))
            .expect("commands")
            .contains("stop ")
    );
}

#[test]
fn refuses_unrelated_or_redirected_definitions_before_calling_the_manager() {
    for platform in [System::Launchd(501), System::Systemd] {
        let root = tempfile::tempdir().expect("profile");
        let service = emulate(root.path(), platform);
        let old = "another program";
        service.write(old, None).expect("fixture");
        for action in [
            Action::Install,
            Action::Stop,
            Action::Start,
            Action::Uninstall,
        ] {
            assert_eq!(
                service.apply(action, || Ok(())).expect_err("foreign"),
                FOREIGN
            );
        }
        let other = root.path().join("foreign");
        fs::rename(&service.unit, &other).expect("rename");
        std::os::unix::fs::symlink(&other, &service.unit).expect("link");
        assert_eq!(
            service
                .apply(Action::Uninstall, || Ok(()))
                .expect_err("symlink"),
            FOREIGN
        );
        assert_eq!(fs::read_to_string(&other).expect("read"), old);
        assert!(!root.path().join("calls").exists());
    }
}

#[test]
fn a_failed_initial_start_does_not_leave_a_launch_on_login_and_a_move_can_be_repaired() {
    for platform in [System::Launchd(501), System::Systemd] {
        let root = tempfile::tempdir().expect("profile");
        let mut service = emulate(root.path(), platform);
        let fail = root.path().join("active.fail");
        fs::create_dir(&fail).expect("simulate unavailable manager");
        assert!(service.apply(Action::Install, || Ok(())).is_err());
        assert!(!service.unit.exists());
        assert!(service.authorize(&service.profile).is_err());
        fs::remove_dir(fail).expect("restore");
        assert_eq!(
            service
                .apply(Action::Install, || Ok(()))
                .expect("install")
                .state,
            State::Running
        );
        service.authorize(&service.profile).expect("own launch");
        assert!(
            service
                .authorize(&root.path().join("another-profile"))
                .is_err()
        );
        service.program = "/Applications/New Globe.app/Contents/MacOS/globe".into();
        assert!(service.authorize(&service.profile).is_err());
        assert!(
            service
                .apply(Action::Status, || Ok(()))
                .expect("new app")
                .moved
        );
        assert!(service.apply(Action::Start, || Ok(())).is_err());
        assert!(
            service
                .apply(Action::Install, || Err("in use".into()))
                .is_err()
        );
        assert!(
            !service
                .apply(Action::Install, || Ok(()))
                .expect("repair")
                .moved
        );
        assert_eq!(
            fs::read_to_string(&service.unit).expect("read"),
            service.definition().expect("definition")
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_reads_arguments_back_from_the_installed_fixture() {
    let root = tempfile::tempdir().expect("profile");
    let service = emulate(root.path(), System::Launchd(501));
    service.apply(Action::Install, || Ok(())).expect("install");
    let output = process::capture(
        Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(&service.unit)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
        Duration::from_secs(5),
        Limit::Complete(64 << 10),
        Leftovers::Stop,
        |_| false,
    )
    .expect("read private plist");
    assert!(output.status.success());
    let object: serde_json::Value = serde_json::from_slice(&output.stdout).expect("plist");
    assert_eq!(
        object.get("ProgramArguments"),
        Some(&serde_json::json!([
            service.program,
            "service",
            "run",
            service.profile
        ]))
    );
}
