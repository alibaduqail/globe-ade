use super::*;

#[test]
fn deleting_an_account_clears_its_bindings_in_every_project_only() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let empty = Config::read(root).unwrap();
    let mut store = empty.clone();
    store.add("Work", "my.1password.com").unwrap();
    store.add("Other", "another").unwrap();
    assert!(store.add("work", "third").is_err());
    assert!(store.add("Unsafe", "--account=bad").is_err());
    assert!(store.add("Invalid\nname", "account").is_err());
    let field = "op://Private/Agent key/credential";
    store.bind("project", Agent::Claude, "Work", field).unwrap();
    store.bind("other", Agent::Codex, "Work", field).unwrap();
    store.bind("project", Agent::Codex, "Other", field).unwrap();
    store.save(root, &empty).unwrap();
    let mut next = Config::read(root).unwrap();
    assert!(next == store);
    assert!(next.binding("other", Agent::Claude).is_none());
    assert_eq!(
        next.binding("project", Agent::Claude).unwrap().provider,
        "Work"
    );
    assert!(empty.save(root, &empty).is_err());
    next.remove("Work");
    next.save(root, &store).unwrap();
    let saved = Config::read(root).unwrap();
    assert!(saved.binding("other", Agent::Codex).is_none());
    assert!(saved.binding("project", Agent::Claude).is_none());
    assert_eq!(
        saved.binding("project", Agent::Codex).unwrap().provider,
        "Other"
    );
    let text = std::fs::read_to_string(root.join(FILE)).unwrap();
    assert!(text.contains(field));
    assert!(!text.contains("my.1password.com"));
}

#[test]
fn only_the_op_process_receives_valid_headless_credentials_and_one_reference() {
    let temp = tempfile::tempdir().unwrap();
    let tool = temp.path().join("op");
    let marker = temp.path().join("ran");
    globe_testing::script(
        &tool,
        &format!(
            r#"#!/bin/sh
set -eu
[ "$PWD" = / ] && [ "$PATH" = /usr/bin:/bin ] || exit 1
[ -z "${{UNRELATED:-}}" ] || exit 1
[ "$#" -eq 5 ] && [ "$1" = --cache=false ] && [ "$2" = read ] || exit 1
[ "$3" = --account=work.example ] && [ "$4" = --no-newline ] || exit 1
[ "$5" = "op://team/build agent/key" ] || exit 1
touch '{}'
[ "${{OP_SERVICE_ACCOUNT_TOKEN:-}}:${{OP_CONNECT_HOST:-}}:${{OP_CONNECT_TOKEN:-}}" = 'service-secret::' ] ||
[ "${{OP_SERVICE_ACCOUNT_TOKEN:-}}:${{OP_CONNECT_HOST:-}}:${{OP_CONNECT_TOKEN:-}}" = ':https://connect.invalid:connect-secret' ] || exit 1
printf '  fixture-secret  '
"#,
            marker.display()
        ),
    );
    let field = "op://team/build agent/key";
    let read = |env: &[(&str, &str)], reference: &str, stop: bool| {
        op::invoke(
            &tool,
            temp.path(),
            Some("work.example"),
            reference,
            std::time::Duration::from_secs(3),
            || stop,
            |key| {
                env.iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string())
            },
        )
    };
    let service = ("OP_SERVICE_ACCOUNT_TOKEN", "service-secret");
    let host = ("OP_CONNECT_HOST", "https://connect.invalid");
    let token = ("OP_CONNECT_TOKEN", "connect-secret");
    assert!(read(&[service, host, token], field, false).is_err());
    assert!(read(&[host], field, false).is_err());
    assert!(
        read(
            &[("OP_CONNECT_HOST", "http://remote.invalid"), token],
            field,
            false
        )
        .is_err()
    );
    assert!(read(&[service], field, true).is_err());
    for reference in [
        "op://v/i",
        "op://v/i/f?attribute=otp",
        "op://$ENV/item/field",
        "op://v/i/*",
        "op://v/i/f\n",
        "raw-value",
    ] {
        assert!(read(&[service], reference, false).is_err());
    }
    assert!(!marker.exists());
    for env in [vec![service, ("UNRELATED", "no")], vec![host, token]] {
        let secret = read(&env, field, false).unwrap();
        assert_eq!(secret.as_slice(), b"  fixture-secret  ");
    }
    assert!(marker.exists());
    let error = read(&[("OP_SERVICE_ACCOUNT_TOKEN", "bad-secret")], field, false).unwrap_err();
    assert!(
        !error.contains("bad-secret")
            && !error.contains("fixture-secret")
            && !error.contains("team")
    );
}

#[test]
fn only_the_chosen_agent_gets_its_key_and_a_stale_read_never_launches() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let empty = Config::default();
    let mut profile = empty.clone();
    profile.add("Work", "work.example").unwrap();
    profile
        .bind("proj", Agent::Claude, "Work", "op://work/agent/credential")
        .unwrap();
    profile.save(root, &empty).unwrap();
    let access = Access::load(root, "proj", Agent::Claude).unwrap().unwrap();
    assert!(Access::load(root, "proj", Agent::Codex).unwrap().is_none());
    assert!(
        Access::load(root, "other", Agent::Claude)
            .unwrap()
            .is_none()
    );
    assert!(!format!("{access:?}").contains("work/agent"));
    let mut command = std::process::Command::new("/usr/local/bin/claude");
    command
        .env("OP_CONNECT_TOKEN", "private")
        .env("OP_SESSION_b", "private")
        .env("KEEP", "safe");
    strip(&mut command);
    let key = || zeroize::Zeroizing::new(b"fixture-provider-key".to_vec());
    let guard = access
        .authorize(&mut command, Agent::Claude, |account, reference| {
            assert_eq!(account, "work.example");
            assert_eq!(reference, "op://work/agent/credential");
            Ok(key())
        })
        .unwrap();
    assert!(
        !command
            .get_args()
            .any(|s| s.to_string_lossy().contains("fixture-provider"))
    );
    let env = command
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_str()?, v?.to_str()?)))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(env.get("ANTHROPIC_API_KEY"), Some(&"fixture-provider-key"));
    assert_eq!(env.get("KEEP"), Some(&"safe"));
    assert!(!env.keys().any(|k| k.starts_with("OP_")));
    assert!(guard.exposed(r#"{"text":"fixture-provider-key"}"#));
    assert!(guard.exposed(r#"{"text":"fixture-\u0070rovider-key"}"#));
    assert!(!guard.exposed(r#"{"text":"public"}"#));
    assert!(
        access
            .authorize(&mut command, Agent::Codex, |_, _| panic!("wrong provider"))
            .is_err()
    );
    let mut next = std::process::Command::new("/usr/local/bin/claude");
    assert!(
        access
            .authorize(&mut next, Agent::Claude, |_, _| {
                empty.save(root, &profile)?;
                Ok(key())
            })
            .is_err()
    );
    assert!(!next.get_envs().any(|(_, v)| v.is_some()));
}

#[test]
fn helpers_and_terminal_programs_do_not_inherit_the_hosts_op_session() {
    use crate::process::{Leftovers, Limit, capture};
    use crate::runtime::servers::reference;
    use std::process::{Command, Stdio};
    let mut helper = Command::new("/usr/bin/env");
    helper
        .env_clear()
        .env("KEEP", "ok")
        .env("OP_CONNECT_TOKEN", "private")
        .env("OP_SERVICE_ACCOUNT_TOKEN", "private")
        .stdout(Stdio::piped());
    let output = capture(
        &mut helper,
        std::time::Duration::from_secs(2),
        Limit::Complete(1024),
        Leftovers::Stop,
        |_| false,
    )
    .unwrap();
    assert_eq!(output.stdout, b"KEEP=ok\n");
    let mut args = vec!["-c".to_owned(), "exec /usr/bin/env".to_owned()];
    let mut variables = vec![
        ("OP_SESSION_123".to_owned(), "private".to_owned()),
        ("KEEP".to_owned(), "ok".to_owned()),
    ];
    let path = launch::terminal_with(
        "/bin/sh",
        &mut args,
        &mut variables,
        &["OP_CONNECT_TOKEN".into(), "OP_SERVICE_ACCOUNT_TOKEN".into()],
    );
    let shell = Command::new(path)
        .args(args)
        .env_clear()
        .envs(variables)
        .env("OP_CONNECT_TOKEN", "private")
        .env("OP_SERVICE_ACCOUNT_TOKEN", "private")
        .output()
        .unwrap();
    assert!(shell.status.success());
    let visible = String::from_utf8(shell.stdout).unwrap();
    assert!(visible.lines().any(|line| line == "KEEP=ok"));
    assert!(!visible.lines().any(|line| line.starts_with("OP_")));
    assert_eq!(reference("${OP_SERVICE_ACCOUNT_TOKEN}", false), None);
    assert_eq!(reference("Bearer ${env:OP_CONNECT_TOKEN}", true), None);
    assert!(reference("Bearer ${MY_KEY}", true).is_some());
}

#[test]
fn a_program_override_never_gets_a_project_credential_or_starts_the_cli() {
    use crate::{
        git::Workspace,
        runtime::{self, Settings, Update},
        session::Session,
    };
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let mut profile = Config::default();
    profile.add("Personal", "private.example").unwrap();
    profile
        .bind(
            "local",
            Agent::Claude,
            "Personal",
            "op://private/token/credential",
        )
        .unwrap();
    profile.save(root, &Config::default()).unwrap();
    let cli = root.join("claude");
    let marker = root.join("unexpected");
    globe_testing::script(&cli, &format!("#!/bin/sh\ntouch '{}'\n", marker.display()));
    let settings = Settings {
        credentials: Access::load(root, "local", Agent::Claude).unwrap(),
        ..Settings::default()
    };
    let payload = serde_json::to_string(&settings).unwrap();
    assert!(!payload.contains("private") && !payload.contains("credentials"));
    let checked = Workspace::Project(root.into()).check().unwrap();
    let (_agent, updates) = runtime::start_claude(
        cli,
        checked,
        &Session::new(),
        None,
        settings,
        Box::new(|_| panic!("unexpected process")),
    );
    let error = updates.recv_blocking().unwrap();
    let Update::Error(message) = error else {
        panic!("must refuse the override")
    };
    assert!(message.contains("installed provider"));
    assert!(!message.contains("private.example") && !message.contains("op://"));
    assert!(!marker.exists());
}

#[test]
fn editing_keeps_the_same_audience_and_rejects_duplicate_names_or_tokens() {
    let mut store = Config::default();
    for candidate in [
        "ops_fixtureLongSyntheticToken",
        "sk-fake-openai-key",
        "github_pat_fake",
        "eyJhbGciOiJub25lIn0.payload.test",
    ] {
        assert!(store.add(candidate, "work.example").is_err());
        assert!(store.add("Work", candidate).is_err());
    }
    store.add("Work", "work.example").unwrap();
    store.add("Other", "other.account").unwrap();
    store
        .bind("one", Agent::Codex, "Work", "op://team/editor/key")
        .unwrap();
    store
        .bind("two", Agent::Claude, "Work", "op://team/cli/key")
        .unwrap();
    let original = store.clone();
    assert!(store.edit("Work", "Other", "duplicate").is_err());
    assert!(store == original);
    assert_eq!(store.uses("Work"), 2);
    store.edit("Work", "Engineering", "team.example").unwrap();
    assert_eq!(store.providers()["Engineering"], "team.example");
    assert_eq!(store.uses("Work"), 0);
    assert_eq!(store.uses("Engineering"), 2);
    assert_eq!(
        store.binding("one", Agent::Codex).unwrap().reference,
        "op://team/editor/key"
    );
    assert_eq!(
        store.binding("two", Agent::Claude).unwrap().provider,
        "Engineering"
    );
    assert!(store.binding("one", Agent::Claude).is_none());
    store.clear("one", Agent::Codex);
    assert!(store.binding("one", Agent::Codex).is_none());
    assert!(store.binding("two", Agent::Claude).is_some());
    assert_eq!(store.uses("Engineering"), 1);
}

#[test]
fn checking_an_agent_binding_rejects_invalid_values_and_raw_credentials_in_references() {
    assert!(check_key(b"fixture-provider-key").is_ok());
    for bytes in [
        &b"too tiny"[..],
        b"key\nwith-newline",
        b"a\0key",
        b"\xff-keynot-a-key",
    ] {
        assert!(check_key(bytes).is_err());
    }
    assert!(check_reference("op://vault/ops_example/key").is_err());
}

#[test]
fn an_unsafe_or_ambiguous_reference_store_never_falls_back_to_agent_sign_in() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let path = root.join(FILE);
    let mut profile = Config::default();
    profile.add("Work", "work.example").unwrap();
    profile
        .bind("project", Agent::Claude, "Work", "op://vault/agent/key")
        .unwrap();
    profile.save(root, &Config::default()).unwrap();
    let file = std::fs::metadata(&path).unwrap();
    assert_eq!(file.mode() & 0o077, 0);
    let elsewhere = root.join("moved");
    std::fs::rename(&path, &elsewhere).unwrap();
    symlink(&elsewhere, &path).unwrap();
    assert!(Access::load(root, "project", Agent::Claude).is_err());
    assert!(Config::default().save(root, &profile).is_err());
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&elsewhere, &path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Access::load(root, "project", Agent::Claude).is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(
        &path,
        r#"{"providers":{"Work":"work.example","Work":"other.example"},"projects":{}}"#,
    )
    .unwrap();
    assert!(Config::read(root).is_err());
}
