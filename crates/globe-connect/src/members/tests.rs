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
    let entries = after(&Change::Remove(id("server")));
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
fn a_file_that_cannot_be_read_is_never_written_over() {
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
        let kept = fs::read_dir(&folder).expect("folder").flatten();
        let mut kept = kept.map(|entry| fs::read_to_string(entry.path()).expect("file"));
        assert!(kept.any(|text| text == bad), "the damaged file is gone");
        assert!(Members::load(&folder).expect("readable").is_some());
        thread::sleep(Duration::from_millis(2));
    }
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
        .sign(&Change::Remove(id("phone")), again.keys(), 1);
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
        &Change::Remove(second.device.id.clone()),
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
    let entries = after(&Change::Remove(id("phone")));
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
        .merge(&after(&Change::Remove(id("server"))))
        .expect("sound");
    let other = after(&Change::Add(known("tablet").device));
    assert_eq!(members.merge(&other), Err(Problem::Forked));
    assert_eq!(members.stopped(), Some(Stopped::Forked));
    assert_eq!(members.merge(&[]), Ok(false));
    assert!(!members.allows(&phone), "a second list is not forgotten");
    assert!(members.list().device(&id("tablet")).is_none());
    assert!(told.load(Ordering::Relaxed) >= 4);
}
