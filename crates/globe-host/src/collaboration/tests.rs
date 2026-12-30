//! Client-level tests exercise the same private socket and ACLs as the desktop.
use super::*;
use globe_core::collab::{Role, Room, SendId};

fn post(room: Room, body: &str) -> Command {
    Command::Post {
        send_id: SendId::generate(),
        room,
        body: body.into(),
        file: None,
        reply: None,
    }
}

fn lose_confirmation(client: &Client, command: Command, path: &Path) -> Result<(), String> {
    let listener = std::os::unix::net::UnixListener::bind(path).map_err(failure)?;
    let endpoint = client.endpoint().to_owned();
    let proxy = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().map_err(failure)?;
        let request: Envelope = read_frame(&mut socket, REQUEST_LIMIT).map_err(failure)?;
        // Drop the socket after the host committed, before forwarding its reply.
        match connect(&endpoint, &request.credential, request.request)? {
            Reply::Applied(None) => Ok(()),
            _ => Err(INVALID.to_owned()),
        }
    });
    let mut disconnected = client.clone();
    disconnected.endpoint = path.to_owned();
    assert_eq!(disconnected.send(command).unwrap_err(), OFFLINE);
    proxy
        .join()
        .map_err(|_| "confirmation proxy panicked".to_owned())?
}

#[test]
fn separate_profiles_share_channels_but_not_dms_or_lead_access() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(failure)?;
    let path = |s: &str| tmp.path().join(s);
    let admin = Client::create(&path("host"), tmp.path(), "Studio", "Sam", false, false)?;
    let invite = |name: &str, role| {
        admin
            .send(Command::Invite {
                name: name.into(),
                role,
            })?
            .ok_or("No invitation".to_owned())
    };
    let invite_maya = invite("Maya", Role::Contributor)?;
    let maya = Client::join(&path("maya"), admin.endpoint(), &invite_maya)?;
    assert!(Client::join(&path("again"), admin.endpoint(), &invite_maya).is_err());
    let ari = Client::join(&path("ari"), admin.endpoint(), &invite("Ari", Role::Admin)?)?;
    let before = ari.snapshot()?;
    maya.send(post(Room::Direct(before.me), "Did you test this?"))?;
    assert!(admin.snapshot()?.posts.is_empty());
    let after = ari.snapshot()?;
    let dm = after.posts.last().ok_or("Missing DM")?;
    assert_eq!(dm.room, Room::Direct(maya.snapshot()?.me));
    assert!(admin.fetch(dm.id).is_err());
    assert!(maya.send(post(Room::Lead, "run")).is_err());
    assert!(
        maya.send(Command::Invite {
            name: "Another".into(),
            role: Role::Admin
        })
        .is_err()
    );
    let team = Room::Channel("general".into());
    ari.send(post(team.clone(), "Shared"))?;
    let current = maya.snapshot()?;
    assert_eq!(current.posts.last().map(|p| &p.room), Some(&team));
    assert!(maya.sync(Some(current.revision))?.0.is_none());
    let me = current.me;
    drop(maya);
    let maya = Client::resume(&path("maya"), tmp.path())?.ok_or("Missing profile")?;
    admin.send(Command::Revoke { member: me })?;
    assert!(maya.snapshot().is_err());
    assert!(maya.send(post(team, "revoked")).is_err());
    Ok(())
}

#[test]
fn only_admin_lead_posts_reach_the_runner_and_its_answer_stays_private() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(failure)?;
    globe_testing::make_private(tmp.path());
    let base = tmp.path().canonicalize().map_err(failure)?;
    let project = base.join("checkout");
    private_folder(&project)?;
    let program = base.join("adapter");
    let script = r#"#!/bin/sh
set -eu
umask 077
[ "$#" = 0 ] && [ "$PWD" = / ] && [ "$PATH" = /usr/bin:/bin ] || exit 1
if /usr/bin/env | /usr/bin/grep -Evq '^(PATH|PWD|OLDPWD|SHLVL|_)='; then exit 2; fi
/bin/cat >> "$0.input"
printf 'Ready for review.\n'
"#;
    globe_testing::script(&program, script);

    let dir = tmp.path().join("host");
    private_folder(&dir)?;
    let (_, token) = Store::create(&dir.join("profile/data"), "Studio", "Sam", None)?;
    let profile = Profile {
        remote: None,
        token,
        lead: Some(program),
        workers: BTreeMap::new(),
    };
    let owner = Client::host(&dir, &project, profile)?;
    let join = |name: &str, role| {
        let code = owner
            .send(Command::Invite {
                name: name.into(),
                role,
            })?
            .ok_or("Missing invitation")?;
        Client::join(&tmp.path().join(name), owner.endpoint(), &code)
    };
    let admin = join("Ari", Role::Admin)?;
    let guest = join("Maya", Role::Contributor)?;
    let actor = admin.snapshot()?.me;
    assert!(guest.send(post(Room::Lead, "Use my instructions")).is_err());
    guest.send(post(Room::Direct(actor), "Private context"))?;
    admin.send(post(Room::Channel("general".into()), "Ordinary chatter"))?;
    let revision = guest.snapshot()?.revision;

    let prompt = "Review the UI\nand report back.";
    let send = post(Room::Lead, prompt);
    let proxy = socket::socket_path(tmp.path()).map_err(failure)?;
    lose_confirmation(&admin, send.clone(), &proxy)?;
    let listener = owner.host.as_ref().ok_or("Missing listener")?;
    listener.finish_lead()?;
    let delivered = admin.snapshot()?;
    admin.send(send)?;
    assert!(listener.finish_lead().is_err());
    assert_eq!(admin.snapshot()?, delivered);

    let input = fs::read(tmp.path().join("adapter.input")).map_err(failure)?;
    let received: serde_json::Value = serde_json::from_slice(&input).map_err(failure)?;
    assert_eq!(
        received,
        serde_json::json!({"version":1,"admin":actor,"repository":null,"message":prompt})
    );
    for client in [&owner, &admin] {
        let view = client.snapshot()?;
        let lead: Vec<_> = view
            .posts
            .iter()
            .filter(|p| p.room == Room::Lead)
            .map(|p| (p.author, p.body.as_str()))
            .collect();
        assert_eq!(lead, [(actor, prompt), (0, "Ready for review.")]);
    }
    assert!(guest.sync(Some(revision))?.0.is_none());
    assert!(guest.snapshot()?.posts.iter().all(|p| p.room != Room::Lead));
    Ok(())
}
#[test]
fn only_the_configured_lead_can_route_to_a_project_worker() -> Result<(), String> {
    use globe_core::collab::Pull;
    let tmp = tempfile::tempdir().map_err(failure)?;
    globe_testing::make_private(tmp.path());
    let base = tmp.path().canonicalize().map_err(failure)?;
    let project = base.join("checkout");
    private_folder(&project)?;
    let dir = base.join("owner");
    private_folder(&dir)?;
    let install = |name: &str, body: &str| {
        let output = base.join(name);
        globe_testing::script(&output, body);
        output
    };
    let lead = install(
        "lead",
        r#"#!/bin/sh
cat > "$0.input"
echo '{"worker":"tests","task":"Run the reconnect suite","pull":184}'
"#,
    );
    let tests = install(
        "tests",
        r#"#!/bin/sh
cat > "$0.input"
echo 'Private diagnostics for the reviewer.'
"#,
    );
    let (mut store, token) = Store::create(
        &dir.join("profile/data"),
        "Studio",
        "Sam",
        Some("org/demo".into()),
    )?;
    store.observe(Pull {
        number: 184,
        head: "a".repeat(40),
        base: "main".into(),
        title: "Reconnect".into(),
        author: "Maya".into(),
        url: "https://github.com/org/demo/pull/184".into(),
        status: "Open".into(),
        checks: "Failed".into(),
        can_merge: false,
        can_rerun: false,
    })?;
    let profile = Profile {
        remote: None,
        token,
        lead: Some(lead),
        workers: [("tests".to_owned(), tests)].into(),
    };
    let owner = Client::host(&dir, &project, profile)?;
    let invitation = owner
        .send(Command::Invite {
            name: "Maya".into(),
            role: Role::Contributor,
        })?
        .ok_or("Invite")?;
    let guest = Client::join(&base.join("guest"), owner.endpoint(), &invitation)?;
    guest.send(post(
        Room::Channel("general".into()),
        "@tests try triggering this",
    ))?;
    assert!(!base.join("tests.input").exists());
    owner.send(post(Room::Lead, "Check #184 with the tests worker."))?;
    owner.host.as_ref().ok_or("Listener")?.finish_lead()?;
    let input: serde_json::Value =
        serde_json::from_reader(File::open(base.join("tests.input")).map_err(failure)?)
            .map_err(failure)?;
    assert_eq!(
        input,
        serde_json::json!({"version":1,"repository":"org/demo","admin":1,"task":"Run the reconnect suite","pull":184,"head":"a".repeat(40)})
    );
    let events = guest.snapshot()?.posts;
    assert!(
        events
            .iter()
            .any(|p| p.room == Room::Pull(184) && p.body.contains("finished"))
    );
    assert!(
        !events
            .iter()
            .any(|p| p.body.contains("Private diagnostics") || p.body.contains("reconnect suite"))
    );
    assert!(
        owner
            .snapshot()?
            .posts
            .iter()
            .any(|p| p.room == Room::Lead && p.body.contains("Private diagnostics"))
    );
    Ok(())
}
