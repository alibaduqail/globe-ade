use super::*;
use tempfile::TempDir;

fn team() -> (TempDir, Store, String) {
    let dir = tempfile::tempdir().expect("private test profile");
    let (team, owner) = Store::create(
        &dir.path().join("team"),
        "Globe",
        "Ava",
        Some("demo/app".into()),
    )
    .expect("create a team");
    (dir, team, owner)
}

fn invite(team: &mut Store, owner: &str, name: &str, role: Role) -> String {
    team.apply(
        owner,
        Command::Invite {
            name: name.into(),
            role,
        },
    )
    .expect("issue invitation")
    .expect("invitation code")
}

fn join(team: &mut Store, owner: &str, name: &str, role: Role) -> String {
    let invitation = invite(team, owner, name, role);
    team.redeem(&invitation).expect("redeem invitation")
}

#[test]
fn invitations_are_spent_once_and_revocation_survives_reopening()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, mut board, owner) = team();
    let invitation = invite(&mut board, &owner, "Maya", Role::Contributor);
    assert!(board.view(&invitation).is_err());
    let session = board.redeem(&invitation)?;
    let guest = board.view(&session)?;
    assert!(!guest.admin());
    let admin = join(&mut board, &owner, "Ali", Role::Admin);
    assert!(board.view(&admin)?.admin());
    assert!(
        board
            .apply(
                &session,
                Command::Invite {
                    name: "Join".into(),
                    role: Role::Admin
                }
            )
            .is_err()
    );
    assert!(board.apply(&admin, Command::Revoke { member: 1 }).is_err());
    let disk = std::fs::read_to_string(dir.path().join("team").join("TEAM.json"))?;
    for credential in [&owner, &admin, &session, &invitation] {
        assert!(!disk.contains(credential));
    }
    let mut board = Store::open(&dir.path().join("team"))?;
    assert!(board.redeem(&invitation).is_err());
    assert_eq!(board.view(&session)?.me, guest.me);
    board.apply(&owner, Command::Revoke { member: guest.me })?;
    let board = Store::open(&dir.path().join("team"))?;
    assert!(board.view(&session).is_err());
    assert!(board.revision(&session).is_err());
    assert!(board.view(&admin)?.admin());
    Ok(())
}

fn post(room: Room, reply: Option<u64>) -> Command {
    Command::Post {
        send_id: SendId::generate(),
        room,
        body: "A message".into(),
        reply,
        file: None,
    }
}

#[test]
fn team_profiles_keep_room_reads_and_validate_thread_cursors() -> Result<(), String> {
    let (dir, mut t, owner) = team();
    let room = Room::Channel("general".into());
    let maya = join(&mut t, &owner, "Maya", Role::Contributor);
    t.system(Room::Lead, "Admins only".into())?;
    let private = t.revision(&owner)?;
    t.apply(&owner, post(room.clone(), None))?;
    let root = t.revision(&owner)?;
    t.apply(&owner, post(room.clone(), Some(root)))?;
    let reply = t.revision(&owner)?;
    let seen = |thread, through| Command::Seen {
        room: room.clone(),
        thread,
        through,
    };
    t.apply(&maya, seen(None, root))?;
    let path = dir.path().join("team");
    let mut legacy = serde_json::to_value(&t.data).map_err(|e| e.to_string())?;
    for account in legacy["accounts"].as_array_mut().expect("accounts") {
        let account = account.as_object_mut().expect("account");
        account.remove("thread_seen");
        account.remove("sent");
    }
    let legacy = serde_json::from_value(legacy).map_err(|e| e.to_string())?;
    disk::persist(&path, &legacy, false)?;
    let mut t = Store::open(&path)?;
    assert_eq!(t.view(&maya)?.seen, [(room.clone(), root)]);
    assert!(t.apply(&maya, seen(None, reply)).is_err());
    assert!(t.apply(&maya, seen(Some(reply), reply)).is_err());
    assert!(t.apply(&maya, seen(Some(root), private)).is_err());
    t.apply(&maya, seen(Some(root), reply))?;
    let revision = t.revision(&maya)?;
    t.apply(&maya, seen(Some(root), root))?;
    assert_eq!(t.revision(&maya)?, revision);
    let t = Store::open(&path)?;
    assert_eq!(t.view(&maya)?.thread_seen.get(&root), Some(&reply));
    assert!(t.view(&owner)?.thread_seen.is_empty());
    Ok(())
}

#[test]
fn post_receipts_survive_restart_and_bind_the_sender_and_attachment() -> Result<(), String> {
    let (dir, mut t, owner) = team();
    let maya = join(&mut t, &owner, "Maya", Role::Contributor);
    let send_id = SendId::generate();
    let message = |send_id, data: &str| Command::Post {
        send_id,
        room: Room::Channel("general".into()),
        body: "Draft".into(),
        file: Some(("draft.md".into(), data.into())),
        reply: None,
    };
    t.apply(&maya, message(send_id, "aGk="))?;
    let posted = t.view(&owner)?;
    let mut t = Store::open(&dir.path().join("team"))?;
    t.apply(&maya, message(send_id, "aGk="))?;
    assert!(t.apply(&maya, message(send_id, "Ynk=")).is_err());
    assert_eq!(t.view(&owner)?, posted);
    assert_eq!(t.file(&maya, posted.posts[0].id)?.1, "aGk=");
    t.apply(&maya, message(SendId::generate(), "aGk="))?;
    t.apply(&owner, message(send_id, "aGk="))?;
    assert_eq!(t.view(&owner)?.posts.len(), 3);
    Ok(())
}

#[test]
fn a_dm_and_its_file_stay_between_the_two_people_even_from_admins()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, mut t, owner) = team();
    let a = join(&mut t, &owner, "Maya", Role::Contributor);
    let b = join(&mut t, &owner, "Nina", Role::Contributor);
    let a_id = t.identity(&a)?.id;
    let b_id = t.identity(&b)?.id;
    let revision = t.revision(&owner)?;
    t.apply(
        &a,
        Command::Post {
            send_id: SendId::generate(),
            room: Room::Direct(b_id),
            body: String::new(),
            reply: None,
            file: Some(("draft.md".into(), "aGk=".into())),
        },
    )?;
    let dm = t.view(&b)?.posts.remove(0);
    assert_eq!(dm.room, Room::Direct(a_id));
    assert_eq!(dm.author, a_id);
    assert_eq!(t.file(&b, dm.id)?, ("draft.md".into(), "aGk=".into()));
    assert!(t.file(&owner, dm.id).is_err());
    let reaction = Command::React {
        post: dm.id,
        emoji: "👍".into(),
    };
    assert!(t.apply(&owner, reaction.clone()).is_err());
    assert!(
        t.apply(&owner, post(Room::Direct(a_id), Some(dm.id)))
            .is_err()
    );
    assert!(
        t.apply(&a, post(Room::Channel("general".into()), Some(dm.id)))
            .is_err()
    );
    assert!(
        t.apply(
            &owner,
            Command::Seen {
                room: Room::Direct(a_id),
                thread: None,
                through: dm.id
            }
        )
        .is_err()
    );
    t.apply(&b, reaction)?;
    t.apply(
        &b,
        Command::Seen {
            room: Room::Direct(a_id),
            thread: None,
            through: dm.id,
        },
    )?;
    t.apply(&b, post(Room::Direct(a_id), Some(dm.id)))?;
    assert_eq!(t.revision(&owner)?, revision);
    assert!(t.view(&owner)?.posts.is_empty());
    let t = Store::open(&dir.path().join("team"))?;
    let sender = t.view(&a)?;
    assert_eq!(sender.posts[1].room, Room::Direct(b_id));
    assert_eq!(sender.posts[0].reactions[0].1, [b_id]);
    assert!(sender.seen.is_empty());
    assert_eq!(t.view(&b)?.seen, [(Room::Direct(a_id), dm.id)]);
    assert_eq!(t.file(&a, dm.id)?.1, "aGk=");
    Ok(())
}

#[test]
fn the_lead_is_admin_only_and_channels_do_not_accept_directory_traversal()
-> Result<(), Box<dyn std::error::Error>> {
    let (_dir, mut t, owner) = team();
    let a = join(&mut t, &owner, "Maya", Role::Contributor);
    let admin = join(&mut t, &owner, "Ali", Role::Admin);
    let make = Command::CreateChannel {
        name: "design".into(),
    };
    assert!(t.apply(&a, make.clone()).is_err());
    t.apply(&admin, make)?;
    assert!(
        t.apply(
            &a,
            Command::Post {
                send_id: SendId::generate(),
                room: Room::Channel("design".into()),
                body: "".into(),
                reply: None,
                file: Some(("../TEAM.json".into(), "aGk=".into()))
            }
        )
        .is_err()
    );
    assert!(t.apply(&a, post(Room::Lead, None)).is_err());
    t.apply(&admin, post(Room::Lead, None))?;
    t.system(Room::Lead, "Admin update".into())?;
    assert!(t.view(&a)?.posts.is_empty());
    assert_eq!(t.view(&owner)?.posts.len(), 2);
    Ok(())
}

fn pull(head: &str) -> Pull {
    Pull {
        number: 184,
        title: "Keep drafts".into(),
        head: head.into(),
        base: "main".into(),
        url: "https://github.com/demo/app/pull/184".into(),
        author: "Maya".into(),
        status: "Open".into(),
        checks: "1 failed".into(),
        can_merge: false,
        can_rerun: true,
    }
}

fn request(head: &str) -> Command {
    Command::Request {
        number: 184,
        head: head.into(),
    }
}

fn report(run: u64) -> Command {
    Command::Report { run, success: true }
}

#[test]
fn only_one_admin_can_accept_and_report_a_request_for_the_reviewed_commit()
-> Result<(), Box<dyn std::error::Error>> {
    let (dir, mut t, owner) = team();
    let guest = join(&mut t, &owner, "Maya", Role::Contributor);
    let admin = join(&mut t, &owner, "Ali", Role::Admin);
    let sha = "1".repeat(40);
    let changed = "2".repeat(40);
    t.observe(pull(&sha))?;
    let revision = t.revision(&owner)?;
    t.observe(pull(&sha))?;
    assert_eq!(t.revision(&owner)?, revision);
    let root = t.view(&guest)?.posts[0].id;
    for actor in [&guest, &admin] {
        assert!(t.apply(actor, post(Room::Pull(184), None)).is_err());
        assert!(t.apply(actor, post(Room::Pull(184), Some(root))).is_err());
        assert!(
            t.apply(
                actor,
                Command::React {
                    post: root,
                    emoji: "👍".into()
                }
            )
            .is_err()
        );
    }
    t.apply(&guest, request(&sha))?;
    assert!(t.apply(&owner, request(&sha)).is_err());
    let run = t.view(&owner)?.runs[0].id;
    let approve = Command::Decide { run, approve: true };
    assert!(t.apply(&guest, approve.clone()).is_err());
    t.observe(pull(&changed))?;
    assert!(t.apply(&owner, approve).is_err());
    assert_eq!(t.view(&owner)?.runs[0].state, Progress::Superseded);
    assert!(t.apply(&guest, request(&sha)).is_err());
    t.apply(&guest, request(&changed))?;
    let run = t.view(&owner)?.runs[1].id;
    let approve = Command::Decide { run, approve: true };
    t.apply(&owner, approve.clone())?;
    assert!(t.apply(&admin, approve).is_err());
    assert!(t.apply(&admin, report(run)).is_err());
    t.apply(&owner, report(run))?;
    assert!(t.apply(&owner, report(run)).is_err());
    assert!(t.apply(&guest, request(&changed)).is_err());
    assert!(!t.view(&owner)?.pulls[0].can_merge);
    t.observe(Pull {
        checks: "In progress".into(),
        can_rerun: false,
        ..pull(&changed)
    })?;
    t.observe(pull(&changed))?;
    t.apply(&guest, request(&changed))?;
    let run = t.view(&admin)?.runs[2].id;
    t.apply(&admin, Command::Decide { run, approve: true })?;
    let mut t = Store::open(&dir.path().join("team"))?;
    assert_eq!(t.view(&admin)?.runs[2].state, Progress::Failed);
    assert!(t.apply(&admin, report(run)).is_err());
    Ok(())
}

#[test]
fn private_files_and_failed_writes_do_not_expose_or_replace_the_previous_state()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    let (dir, mut board, owner) = team();
    let team_dir = dir.path().join("team");
    assert!(Store::create(&team_dir, "New", "New", None).is_err());
    let invitation = invite(&mut board, &owner, "Maya", Role::Admin);
    let pending = board.view(&owner)?.members.pop().expect("invited member");
    assert!(pending.pending && !pending.active);
    board.apply(&owner, Command::Revoke { member: pending.id })?;
    assert!(board.redeem(&invitation).is_err());
    board.apply(
        &owner,
        Command::Post {
            send_id: SendId::generate(),
            room: Room::Channel("general".into()),
            body: "".into(),
            reply: None,
            file: Some(("notes".into(), "aGk=".into())),
        },
    )?;
    let original = board.view(&owner)?;
    let file = team_dir.join(format!("post-{}", original.posts[0].id));
    let moved = dir.path().join("outside");
    fs::rename(&file, &moved)?;
    symlink(moved, file)?;
    assert!(board.file(&owner, original.posts[0].id).is_err());
    let private = team_dir.metadata()?.permissions();
    let mut exposed = private.clone();
    exposed.set_mode(private.mode() | 0o050);
    fs::set_permissions(&team_dir, exposed)?;
    assert!(board.apply(&owner, post(Room::Lead, None)).is_err());
    assert!(Store::open(&team_dir).is_err());
    assert_eq!(board.view(&owner)?, original);
    fs::set_permissions(&team_dir, private)?;
    let restored = Store::open(&team_dir)?;
    assert_eq!(restored.view(&owner)?, original);
    Ok(())
}

#[test]
fn updates_include_only_changed_visible_posts_and_reconcile_reactions() -> Result<(), String> {
    let (_dir, mut store, owner) = team();
    let maya = join(&mut store, &owner, "Maya", Role::Contributor);
    let room = Room::Channel("general".to_string());
    store.apply(&owner, post(room.clone(), None))?;
    let first = store.revision(&owner)?;
    store.apply(&maya, post(room.clone(), None))?;
    let mut view = store.view(&maya)?;
    store.apply(&owner, post(Room::Lead, None))?;
    store.apply(
        &owner,
        Command::React {
            post: first,
            emoji: "👀".into(),
        },
    )?;
    store.apply(&owner, post(room.clone(), None))?;
    let last = store.revision(&owner)?;
    let updates = store.changes(&maya, view.revision)?;
    assert_eq!(
        updates.posts.iter().map(|p| p.id).collect::<Vec<_>>(),
        [first, last]
    );
    view.reconcile(updates);
    assert_eq!(view, store.view(&maya)?);
    store.apply(
        &maya,
        Command::Seen {
            room,
            thread: None,
            through: last,
        },
    )?;
    let read = store.changes(&maya, view.revision)?;
    assert!(read.posts.is_empty());
    view.reconcile(read);
    assert_eq!(view, store.view(&maya)?);
    Ok(())
}
