//! The CLI must never initialize graphics, import an unrelated project or
//! change the source database while inspecting a backup.
#![allow(clippy::disallowed_methods)]
#[path = "cli/gateway.rs"]
mod gateway;

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_globe"))
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .output()
        .expect("run native CLI")
}

#[test]
fn the_example_in_the_compatibility_guide_compiles() {
    let guide = include_str!("../../../docs/workflow-compatibility.md");
    let (_, rest) = guide.split_once("```ts\n").unwrap();
    let (source, _) = rest.split_once("```").unwrap();
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("sweep.ts");
    fs::write(&file, source).unwrap();
    let result = invoke(
        home.path(),
        &["workflow", "validate", file.to_str().unwrap()],
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap().trim(),
        "Valid workflow todo-sweep v1 · 4 steps"
    );
}

#[test]
fn importing_an_explicit_snapshot_is_scoped_and_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let project = home.join("first");
    let other = home.join("second");
    for root in [&project, &other] {
        fs::create_dir(root).unwrap();
    }
    let db = home.join("T3 backup #2?.sqlite");
    let file = db.to_str().unwrap();
    let project = project.to_str().unwrap();
    let other = other.to_str().unwrap();
    let init = format!(
        r#"
        PRAGMA journal_mode=WAL;
        CREATE TABLE projection_projects(project_id, workspace_root,has_custom_title,title,default_model_selection_json,deleted_at,archived_at);
        INSERT INTO projection_projects VALUES('p1','{project}',1,'Site',NULL,NULL,NULL),('p2','{other}',0,'Other',NULL,NULL,NULL);
        CREATE TABLE orchestration_v2_projection_threads(thread_id,project_id,title,updated_at,archived_at,deleted_at,active_provider_thread_id, default_provider,payload_json);
        INSERT INTO orchestration_v2_projection_threads VALUES ('thread','p1','An ACP conversation','2026-01-01T00:00:00Z',NULL,NULL,NULL,'acpRegistry','{{}}');
        CREATE TABLE orchestration_v2_projection_provider_threads(thread_id,provider_thread_id,provider,status,payload_json);
        CREATE TABLE orchestration_v2_projection_runs(thread_id,run_id,provider_thread_id,provider,status,payload_json);
        CREATE TABLE orchestration_v2_projection_messages(thread_id,message_id,run_id,created_at,role,payload_json);
        INSERT INTO orchestration_v2_projection_messages VALUES
            ('thread','m1',NULL,10,'user','{{"createdBy":"user","text":"Hello"}}'),
            ('thread','m2',NULL,11,'assistant','{{"text":"A saved answer"}}');
    "#
    );
    let output = Command::new("/usr/bin/sqlite3")
        .args(["-init", "/dev/null", file, &init])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let original = fs::read(&db).unwrap();
    let version = invoke(&home, &["--version"]);
    assert!(version.status.success());
    assert!(
        String::from_utf8(version.stdout)
            .unwrap()
            .contains("Globe ADE")
    );
    let args = ["import-t3", file, project];
    let one = invoke(&home, &args);
    assert!(
        one.status.success(),
        "{}",
        String::from_utf8_lossy(&one.stderr)
    );
    assert!(
        String::from_utf8(one.stdout)
            .unwrap()
            .contains("New projects 1 · New threads 1")
    );
    let two = invoke(&home, &args);
    assert!(
        two.status.success(),
        "{}",
        String::from_utf8_lossy(&two.stderr)
    );
    assert!(
        String::from_utf8(two.stdout)
            .unwrap()
            .contains("New projects 0 · New threads 0")
    );
    assert_eq!(fs::read(&db).unwrap(), original);
    let base = if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        ".config"
    };
    let profile = home.join(base).join("Globe ADE");
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(profile.join("spaces.json")).unwrap()).unwrap();
    assert_eq!(json["projects"].as_array().unwrap().len(), 1);
    assert_eq!(json["projects"][0]["profile"]["name"], "Site");
    let history = globe_engine::history::History::new(profile);
    let listing = history.list(Path::new(project)).unwrap();
    assert_eq!(listing.records.len(), 1);
    assert!(history.list(Path::new(other)).unwrap().records.is_empty());
    assert!(!home.join(".t3").exists());
    assert!(!home.join(base).join("Orbit Code").exists());
}
