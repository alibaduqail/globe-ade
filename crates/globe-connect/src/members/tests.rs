#![allow(clippy::disallowed_methods)]

use super::*;
use crate::{
    list::Change,
    testing::{extend, household, known},
};
use std::{
    os::unix::fs::PermissionsExt,
    sync::{atomic::AtomicUsize, mpsc},
    thread,
    time::Duration,
};

fn computer(folder: &Path) -> Members {
    let (account, who) = ("account".into(), "octocat".into());
    let keys = known("computer").keys;
    Members::join(folder, keys, account, who, household()).expect("saved")
}

fn id(name: &str) -> String {
    known(name).keys.id().to_owned()
}

/// The household's list with one more entry of the phone's.
fn after(change: &Change) -> Vec<Value> {
    let mut list = household();
    extend(&mut list, change, &known("phone"));
    values(list.entries())
}

#[test]
fn it_comes_back_as_it_was_and_only_its_owner_can_read_it() {
    let dir = tempfile::tempdir().expect("folder");
    let folder = dir.path().join("connect");
    assert!(Members::load(&folder).expect("nothing yet").is_none());
    let members = computer(&folder);
    let entries = after(&Change::Remove(vec![id("server")]));
    assert_eq!(members.merge(&entries), Ok(true));
    assert_eq!(members.merge(&entries), Ok(false));
    members.switch(false);

    let mode = |path: &Path| fs::metadata(path).expect("file").permissions().mode() & 0o777;
    assert_eq!(mode(&folder.join(FILE)), 0o600);
    assert_eq!(mode(&folder), 0o700);
    let again = Members::load(&folder).expect("readable").expect("joined");
    assert_eq!((again.id(), again.account()), (members.id(), "account"));
    assert_eq!(again.keys().channel(), members.keys().channel());
    assert_eq!(again.list().entries(), members.list().entries());
    assert!(!again.on() && !again.allows(&id("phone")));
    again.switch(true);
    assert!(again.allows(&id("phone")));
    assert!(!again.allows(&id("server")) && !again.allows(&id("tablet")));

    again.leave().expect("deleted");
    assert!(!again.allows(&id("phone")));
    assert!(Members::load(&folder).expect("nothing").is_none());
    // Nothing that comes late brings the file back.
    again.switch(true);
    assert!(again.merge(&entries).is_ok());
    assert!(Members::load(&folder).expect("nothing").is_none());
}

#[test]
fn a_file_that_cannot_be_read_stays_until_the_computer_joins_anew() {
    let dir = tempfile::tempdir().expect("folder");
    let folder = dir.path().to_owned();
    computer(&folder);
    let file = folder.join(FILE);
    let good = fs::read_to_string(&file).expect("file");
    // Somebody took the server's entry out of the middle, or wrote half of it.
    let mut parsed: Value = serde_json::from_str(&good).expect("JSON");
    parsed["entries"].as_array_mut().expect("entries").remove(1);
    for bad in [parsed.to_string(), good[..good.len() / 2].to_owned()] {
        fs::write(&file, &bad).expect("write");
        assert!(Members::load(&folder).is_err());
        assert_eq!(fs::read_to_string(&file).expect("file"), bad);
        computer(&folder);
        assert!(Members::load(&folder).expect("readable").is_some());
        assert_eq!(files(&folder), [FILE]);
    }
}

fn files(folder: &Path) -> Vec<String> {
    let files = fs::read_dir(folder).expect("folder").flatten();
    files
        .map(|file| file.file_name().into_string().expect("name"))
        .collect()
}

#[test]
fn no_old_file_with_keys_stays_after_leaving_or_joining_anew() {
    let dir = tempfile::tempdir().expect("folder");
    let old = || {
        for name in [
            "device.unreadable-1.json",
            "device.unreadable-2.json",
            ".tmpAbCdEf",
        ] {
            fs::write(dir.path().join(name), "keys").expect("write");
        }
    };
    old();
    let members = computer(dir.path());
    assert_eq!(files(dir.path()), [FILE]);
    old();
    members.leave().expect("deleted");
    assert_eq!(files(dir.path()), [""; 0]);
}

#[test]
fn a_removal_waits_for_what_is_under_way_and_nothing_starts_after_it() {
    let dir = tempfile::tempdir().expect("folder");
    let members = Arc::new(computer(dir.path()));
    let admitted = members.admit(&id("phone")).expect("listed");
    let (done, heard) = mpsc::channel();
    let removing = thread::spawn({
        let members = members.clone();
        move || {
            members.remove(&id("phone"));
            // A phone that is removed here is gone at once.
            done.send(members.admit(&id("phone")).is_none())
        }
    });
    let early = heard.recv_timeout(Duration::from_millis(100));
    assert!(early.is_err(), "the removal did not wait");
    drop(admitted);
    assert_eq!(heard.recv(), Ok(true));
    removing.join().expect("thread").expect("heard");

    // It holds over a restart, until the list says so.
    let again = Members::load(dir.path()).expect("file").expect("joined");
    assert!(!again.allows(&id("phone")));
    assert_eq!(again.removing(), [id("phone")]);
    let entry = again
        .list()
        .sign(&Change::Remove(vec![id("phone")]), again.keys(), 1);
    assert_eq!(again.merge(&values(&[entry])), Ok(true));
    assert_eq!(again.removing(), [""; 0]);
}

#[test]
fn whoever_a_device_brings_in_after_its_removal_goes_too() {
    let dir = tempfile::tempdir().expect("folder");
    let members = computer(dir.path());
    members.remove(&id("phone"));
    // The relay holds the removal back. The phone lets in a second phone, which
    // lets in another one and is gone again.
    let stranger = || {
        let keys = Keys::new().expect("random");
        let device = Device {
            id: keys.id().into(),
            channel: keys.channel().into(),
            kind: Kind::Phone,
            name: "Stranger".into(),
        };
        crate::testing::Known { device, keys }
    };
    let (second, third) = (stranger(), stranger());
    let mut list = household();
    extend(
        &mut list,
        &Change::Add(second.device.clone()),
        &known("phone"),
    );
    extend(&mut list, &Change::Add(third.device.clone()), &second);
    extend(
        &mut list,
        &Change::Remove(vec![second.device.id.clone()]),
        &second,
    );
    assert_eq!(members.merge(&values(list.entries())), Ok(true));
    assert!(!members.allows(&third.device.id));
    assert_eq!(members.removing(), [id("phone"), third.device.id.clone()]);
    // The computer and the server were there before, and stay.
    assert_eq!(members.list().devices().len(), 4);
}

#[test]
fn a_removal_holds_even_when_it_cannot_be_saved() {
    let dir = tempfile::tempdir().expect("folder");
    let folder = dir.path().join("connect");
    let members = computer(&folder);
    fs::remove_dir_all(&folder).expect("remove");
    fs::write(&folder, "in the way").expect("write");
    let entries = after(&Change::Remove(vec![id("phone")]));
    assert_eq!(members.merge(&entries), Ok(true));
    assert!(!members.allows(&id("phone")));
    assert!(members.unsaved());
}

#[test]
fn two_lists_or_a_newer_one_stop_it_and_junk_does_not() {
    let dir = tempfile::tempdir().expect("folder");
    let members = computer(dir.path());
    let told = Arc::new(AtomicUsize::new(0));
    members.on_change({
        let told = told.clone();
        move || {
            told.fetch_add(1, Ordering::Relaxed);
        }
    });
    let phone = id("phone");
    let junk = serde_json::json!({ "body": "{}", "sig": "" });
    assert!(members.merge(&[junk]).is_err());
    assert!(members.allows(&phone));
    assert_eq!(told.load(Ordering::Relaxed), 0);

    let newer = serde_json::json!({ "body": r#"{"v":2}"#, "sig": encode(&[0; 64]) });
    assert_eq!(members.merge(&[newer]), Err(Problem::Newer));
    assert!(!members.allows(&phone));
    assert_eq!(members.stopped(), Some(Stopped::Newer));
    // The relay has a list again that this Globe can read.
    assert_eq!(members.merge(&[]), Ok(false));
    assert!(members.allows(&phone));

    members
        .merge(&after(&Change::Remove(vec![id("server")])))
        .expect("sound");
    let other = after(&Change::Add(known("tablet").device));
    assert_eq!(members.merge(&other), Err(Problem::Forked));
    assert_eq!(members.stopped(), Some(Stopped::Forked));
    assert_eq!(members.merge(&[]), Ok(false));
    assert!(!members.allows(&phone), "a second list is not forgotten");
    assert!(members.list().device(&id("tablet")).is_none());
    assert!(told.load(Ordering::Relaxed) >= 4);

    // Neither the switch, a newer entry nor a restart makes it forget.
    members.switch(false);
    members.switch(true);
    assert_eq!(members.stopped(), Some(Stopped::Forked));
    let newer = serde_json::json!({ "body": r#"{"v":2}"#, "sig": encode(&[0; 64]) });
    assert!(members.merge(&[newer]).is_err());
    assert_eq!(members.stopped(), Some(Stopped::Forked));
    let again = Members::load(dir.path()).expect("file").expect("joined");
    assert_eq!(again.stopped(), Some(Stopped::Forked));
    assert!(!again.allows(&phone) && !again.serves());
    // Joining anew does.
    drop((members, again));
    assert_eq!(computer(dir.path()).stopped(), None);
    let anew = Members::load(dir.path()).expect("file").expect("joined");
    assert_eq!(anew.stopped(), None);
}

#[test]
fn who_was_there_before_the_question_stays() {
    let dir = tempfile::tempdir().expect("folder");
    let members = computer(dir.path());
    let entries = after(&Change::Add(known("tablet").device));
    let asked = members.list().entries().len();
    assert_eq!(members.merge(&entries), Ok(true));
    // The phone let the tablet in while the question about the phone was open.
    members.remove_all(&[id("phone")], asked);
    assert_eq!(members.removing(), [id("phone"), id("tablet")]);

    let dir = tempfile::tempdir().expect("folder");
    let members = computer(dir.path());
    assert_eq!(members.merge(&entries), Ok(true));
    members.remove_all(&[id("phone")], entries.len());
    assert_eq!(members.removing(), [id("phone")]);
}

#[test]
fn it_never_signs_two_entries_for_one_place() {
    let dir = tempfile::tempdir().expect("folder");
    let members = computer(dir.path());
    let phone = Change::Remove(vec![id("phone")]);
    let server = Change::Remove(vec![id("server")]);
    assert_eq!(members.next_entry(None, 1), Ok(None));
    let first = members.next_entry(Some(&phone), 1).expect("saved");
    assert_eq!(first.as_ref().expect("an entry").1, phone);
    // Whatever is wanted then, and after a restart, the first one goes first.
    assert_eq!(members.next_entry(Some(&server), 2), Ok(first.clone()));
    let members = Members::load(dir.path()).expect("file").expect("joined");
    assert_eq!(members.next_entry(None, 3), Ok(first));

    // Another device was faster, so this place is taken.
    let entries = after(&Change::Add(known("tablet").device));
    assert_eq!(members.merge(&entries), Ok(true));
    assert_eq!(members.next_entry(None, 4), Ok(None));
    let next = members.next_entry(Some(&server), 5).expect("saved");
    assert_eq!(next.expect("an entry").1, server);
}

#[test]
fn an_entry_that_cannot_be_right_or_be_saved_is_not_kept() {
    let dir = tempfile::tempdir().expect("folder");
    let folder = dir.path().join("connect");
    let members = computer(&folder);
    let twice = Change::Add(known("server").device);
    let refused = Err(Unsigned::Problem(Problem::UsedKey));
    assert_eq!(members.next_entry(Some(&twice), 1), refused);
    fs::remove_dir_all(&folder).expect("remove");
    fs::write(&folder, "in the way").expect("write");
    let remove = Change::Remove(vec![id("phone")]);
    let unsaved = Err(Unsigned::Unsaved);
    assert_eq!(members.next_entry(Some(&remove), 2), unsaved);
    fs::remove_file(&folder).expect("remove");
    let next = members.next_entry(Some(&remove), 3).expect("saved");
    assert_eq!(next.expect("an entry").1, remove);
}
