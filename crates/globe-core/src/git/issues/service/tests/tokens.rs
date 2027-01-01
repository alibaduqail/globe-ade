//! Where a pasted token goes, who can use it, and what is left of it afterwards.
use super::*;

/// The stand-in keychain is shared by all tests, so each one counts tokens of its own.
fn connect(host: &Host, token: &str, stop: &Stop) -> Result<Client, String> {
    Client::connect(
        &host.workspace,
        &host.path("profile"),
        Connection::new(Service::Linear, "", "ENG", "", token)?,
        host.path("curl"),
        stop,
    )
}

fn reopen(host: &Host, workspace: &Workspace, profile: &Path) -> Result<Client, String> {
    Client::connected(workspace, profile, || Ok(host.path("curl"))).map(Option::unwrap)
}

fn saved(host: &Host) -> PathBuf {
    host.path("profile/issue-trackers.json")
}

fn load(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Writing in place keeps the file private.
fn overwrite(path: &Path, value: &Value) {
    fs::write(path, value.to_string()).unwrap();
}

fn works(client: &Client) -> bool {
    client.issue(12, &stop()).is_ok()
}

#[test]
fn a_pasted_token_is_kept_outside_the_profile() {
    let (host, _) = linear();
    connect(&host, "token-kept-outside", &stop()).unwrap();
    assert_eq!(vault::holding("token-kept-outside"), 1);
    let files: Vec<_> = fs::read_dir(host.path("profile"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files, [saved(&host)]);
    let text = fs::read_to_string(saved(&host)).unwrap();
    assert!(!text.contains("token-kept-outside"));

    let client = reopen(&host, &host.workspace, &host.path("profile")).unwrap();
    assert!(works(&client));
    let config = fs::read_to_string(host.path("config")).unwrap();
    assert!(config.contains("Authorization: token-kept-outside\""));

    let typed = Connection::new(Service::Linear, "acme", "ENG", "", "token-only-typed").unwrap();
    assert!(serde_json::to_string(&typed).is_err());
}

#[test]
fn a_file_with_a_plain_token_is_refused_and_left_alone() {
    let (host, _) = linear();
    let mut file = load(&saved(&host));
    for connection in file["projects"].as_object_mut().unwrap().values_mut() {
        connection["token"] = json!("token-in-plain-text");
    }
    overwrite(&saved(&host), &file);
    let profile = host.path("profile");
    let why = reopen(&host, &host.workspace, &profile).unwrap_err();
    assert!(!why.contains("token-in-plain-text"));
    assert!(connect(&host, "token-never-stored", &stop()).is_err());
    assert_eq!(vault::holding("token-never-stored"), 0);
    assert_eq!(load(&saved(&host)), file);
}

#[test]
fn an_edited_or_copied_connection_gets_no_token() {
    let refused = |host: &Host, workspace: &Workspace, profile: &Path, what: &str| {
        let before = host.requests();
        let client = reopen(host, workspace, profile).unwrap();
        let why = client.issue(12, &stop()).unwrap_err();
        assert!(why.contains("Connect this tracker again"), "{what}: {why}");
        assert_eq!(host.requests(), before, "{what}");
    };
    let edits = [
        ("site", json!("evil.atlassian.net")),
        ("scope", json!("OPS")),
        ("email", json!("eve@example.com")),
        ("token", json!(format!("saved:{}", uuid::Uuid::new_v4()))),
    ];
    let moved = [("service", json!("azure"))];
    for ((host, client), edits) in [(jira(), edits.as_slice()), (linear(), moved.as_slice())] {
        let profile = host.path("profile");
        let original = load(&saved(&host));
        for (field, value) in edits {
            let mut file = original.clone();
            for connection in file["projects"].as_object_mut().unwrap().values_mut() {
                connection[*field] = value.clone();
            }
            overwrite(&saved(&host), &file);
            refused(&host, &host.workspace, &profile, field);
        }

        let (_other, workspace) = fixture("git@github.com:acme/other.git");
        let mut file = original.clone();
        let projects = file["projects"].as_object_mut().unwrap();
        let connection = projects.values().next().unwrap().clone();
        projects.insert(workspace.project().to_str().unwrap().into(), connection);
        overwrite(&saved(&host), &file);
        refused(&host, &workspace, &profile, "another project");

        let copy = host.path("copy");
        fs::create_dir(&copy).unwrap();
        fs::copy(saved(&host), copy.join("issue-trackers.json")).unwrap();
        refused(&host, &host.workspace, &copy, "another profile");

        overwrite(&saved(&host), &original);
        assert!(works(&client));
    }
}

#[test]
fn replacing_or_removing_a_connection_removes_its_token() {
    let (host, _) = linear();
    let (profile, project) = (host.path("profile"), host.workspace.project());
    let first = connect(&host, "token-replaced-first", &stop()).unwrap();
    let second = connect(&host, "token-replaced-second", &stop()).unwrap();
    assert_eq!(vault::holding("token-replaced-first"), 0);
    assert_eq!(vault::holding("token-replaced-second"), 1);
    assert!(!works(&first) && works(&second));

    let reference = "op://Work/Linear/token";
    let connection = Connection::new(Service::Linear, "acme", "ENG", "", reference).unwrap();
    let before = store::find(&profile, project).unwrap();
    let connection =
        store::connect(&profile, project, before.as_ref(), connection, &stop()).unwrap();
    assert_eq!(vault::holding("token-replaced-second"), 0);
    assert!(
        fs::read_to_string(saved(&host))
            .unwrap()
            .contains(reference)
    );
    assert_eq!(
        store::find(&profile, project).unwrap().as_ref(),
        Some(&connection)
    );
    store::disconnect(&profile, project, &connection).unwrap();
    assert!(store::find(&profile, project).unwrap().is_none());

    let third = connect(&host, "token-removed-third", &stop()).unwrap();
    third.disconnect().unwrap();
    assert_eq!(vault::holding("token-removed-third"), 0);
    assert!(store::find(&profile, project).unwrap().is_none());
}

#[test]
fn a_connection_that_is_not_saved_leaves_no_token_and_keeps_the_old_one() {
    let (host, _) = linear();
    let old = connect(&host, "token-before-failures", &stop()).unwrap();
    let before = load(&saved(&host));

    let why = vault::during(|_| Err(()), || connect(&host, "token-no-vault", &stop())).unwrap_err();
    assert!(why.contains("op://") && !why.contains("Revoke"), "{why}");
    assert_eq!(vault::holding("token-no-vault"), 0);

    // The vault can fail after it stored the token.
    let failed = vault::during(
        |step| if step == "write" { Err(()) } else { Ok(()) },
        || connect(&host, "token-vault-failed", &stop()),
    );
    assert!(failed.unwrap_err().contains("op://"));
    assert_eq!(vault::holding("token-vault-failed"), 0);

    let cancel = stop();
    let during = cancel.clone();
    let cancelled = vault::during(
        move |step| {
            if step == "write" {
                during.now();
            }
            Ok(())
        },
        || connect(&host, "token-cancelled", &cancel),
    );
    assert!(cancelled.is_err());
    assert_eq!(vault::holding("token-cancelled"), 0);
    assert_eq!(load(&saved(&host)), before);

    // A folder in its place makes saving the file fail.
    let (file, kept) = (saved(&host), host.path("kept.json"));
    let moved = (file.clone(), kept.clone());
    let unsaved = vault::during(
        move |step| {
            if step == "write" {
                fs::rename(&moved.0, &moved.1).unwrap();
                fs::create_dir(&moved.0).unwrap();
            }
            Ok(())
        },
        || connect(&host, "token-unsaved", &stop()),
    );
    assert!(unsaved.is_err());
    assert_eq!(vault::holding("token-unsaved"), 0);
    fs::remove_dir(&file).unwrap();
    fs::rename(&kept, &file).unwrap();

    assert_eq!(vault::holding("token-before-failures"), 1);
    assert!(works(&old));
}

#[test]
fn a_token_that_cannot_be_removed_is_reported() {
    let (host, _) = linear();
    let locked = |step: &str| if step == "delete" { Err(()) } else { Ok(()) };
    let client = connect(&host, "token-locked-in", &stop()).unwrap();
    let why = vault::during(locked, || client.disconnect()).unwrap_err();
    assert!(why.contains("still connected"), "{why}");
    assert!(works(&client));

    let why = vault::during(locked, || connect(&host, "token-after-lock", &stop())).unwrap_err();
    assert!(why.contains("previous token"), "{why}");
    let client = reopen(&host, &host.workspace, &host.path("profile")).unwrap();
    assert!(works(&client));
    let config = fs::read_to_string(host.path("config")).unwrap();
    assert!(config.contains("Authorization: token-after-lock\""));
    client.disconnect().unwrap();
    assert_eq!(vault::holding("token-after-lock"), 0);
}

/// Runs a stand-in on every system. The real tool and keyring are never touched.
#[test]
fn secret_tool_gets_the_token_through_a_pipe_and_proves_removal() {
    use vault::secret_tool::{delete, read, write};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let tool = path("secret-tool");
    globe_testing::script(
        &tool,
        r#"#!/bin/sh
dir="${0%/*}"
printf '%s\n' "$*" >> "$dir/arguments"
env >> "$dir/environment"
if test -e "$dir/broken"; then echo "secret-tool: no such service" >&2; exit 1; fi
for account; do :; done
item="$dir/item-$account"
case "$1" in
  store) cat > "$item" ;;
  lookup) test -e "$item" || exit 1; cat "$item" ;;
  clear) if test -e "$dir/locked"; then exit 1; fi; rm "$item" ;;
esac
"#,
    );
    let go = || false;
    assert!(read(&tool, "Globe", "a1", &go).unwrap().is_none());
    write(&tool, "Globe", "a1", TOKEN.as_bytes(), &go).unwrap();
    let found = read(&tool, "Globe", "a1", &go).unwrap().unwrap();
    assert_eq!(found.as_slice(), TOKEN.as_bytes());
    assert!(read(&tool, "Globe", "b2", &go).unwrap().is_none());

    fs::write(path("locked"), "").unwrap();
    assert!(delete(&tool, "Globe", "a1").is_err());
    fs::remove_file(path("locked")).unwrap();
    delete(&tool, "Globe", "a1").unwrap();
    delete(&tool, "Globe", "a1").unwrap();
    assert!(!path("item-a1").exists());

    let arguments = fs::read_to_string(path("arguments")).unwrap();
    assert!(
        arguments.contains("store --label=Globe issue tracker service Globe account a1\n"),
        "{arguments}"
    );
    let environment = fs::read_to_string(path("environment")).unwrap();
    assert!(!arguments.contains(TOKEN) && !environment.contains(TOKEN));
    for line in environment.lines() {
        let name = line.split('=').next().unwrap();
        assert!(
            [
                "PATH",
                "LC_ALL",
                "DBUS_SESSION_BUS_ADDRESS",
                "XDG_RUNTIME_DIR",
                // The shell sets these itself.
                "PWD",
                "OLDPWD",
                "SHLVL",
                "_",
            ]
            .contains(&name),
            "{name}"
        );
    }

    // The real tool would cut this off. A cancelled call starts nothing.
    assert!(write(&tool, "Globe", "c3", &[b'x'; 8192], &go).is_err());
    assert!(write(&tool, "Globe", "c3", TOKEN.as_bytes(), &|| true).is_err());
    assert_eq!(fs::read_to_string(path("arguments")).unwrap(), arguments);
    assert!(!path("item-c3").exists());
    // A service that does not answer is not the same as a missing token.
    fs::write(path("broken"), "").unwrap();
    assert!(read(&tool, "Globe", "a1", &go).is_err());
    assert!(delete(&tool, "Globe", "a1").is_err());
}
