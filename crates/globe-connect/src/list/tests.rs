use super::*;
use crate::testing::{extend, fixture, household, known};
use serde_json::json;
use std::collections::HashSet;

fn problem(name: &Value) -> Problem {
    serde_json::from_value(name.clone()).expect("a problem that both sides know")
}

fn entries(value: &Value) -> &[Value] {
    value.as_array().expect("entries")
}

#[test]
fn every_list_of_the_fixtures_passes_or_fails_as_on_the_phone() {
    let lists: Value = fixture("lists.json");
    for good in entries(&lists["good"]) {
        let list = List::check(entries(&good["entries"])).expect("a good list");
        assert_eq!(json!(list.hashes()), good["hashes"], "{}", good["name"]);
        assert_eq!(json!(list.devices()), good["devices"], "{}", good["name"]);
    }
    let mut seen = HashSet::new();
    for bad in entries(&lists["bad"]) {
        let (all, name) = (entries(&bad["entries"]), &bad["name"]);
        // Everything before the last entry is sound.
        let (last, before) = all.split_last().expect("an entry");
        if !before.is_empty() {
            assert!(List::check(before).is_ok(), "{name}");
        }
        let found = List::check(all).err();
        assert_eq!(found, Some(problem(&bad["problem"])), "{name}");
        // The same entry on top of the same list, as from the relay.
        if !before.is_empty() {
            let mut list = List::check(before).expect("checked above");
            let result = list.merge(std::slice::from_ref(last));
            assert!(result.is_err(), "{name}");
            assert_eq!(list.entries().len(), before.len(), "{name}");
        }
        seen.insert(bad["problem"].to_string());
    }
    assert_eq!(seen.len(), 19, "every problem has a list");
}

#[test]
fn what_others_send_is_merged_as_on_the_phone() {
    let merges: Value = fixture("merges.json");
    for case in entries(&merges["cases"]) {
        let mut list = List::check(entries(&case["have"])).expect("a good list");
        let before = list.entries().to_vec();
        let merged = list.merge(entries(&case["theirs"]));
        let name = &case["name"];
        if case["result"] == "ok" {
            let length = list.entries().len();
            assert_eq!(merged, Ok(length - before.len()), "{name}");
            assert_eq!(json!(length), case["length"], "{name}");
        } else {
            assert_eq!(merged, Err(problem(&case["result"])), "{name}");
            assert_eq!(list.entries(), before, "{name}");
        }
    }
}

#[test]
fn an_entry_signed_here_is_the_one_the_phone_signs() {
    let lists: Value = fixture("lists.json");
    for good in entries(&lists["good"]) {
        let all = entries(&good["entries"]);
        let signers = ["phone", "computer", "server", "tablet"].map(known);
        for (n, entry) in all.iter().enumerate() {
            let before = match n {
                0 => List::default(),
                n => List::check(&all[..n]).expect("a good list"),
            };
            let read = Read::new(entry).expect("a good entry");
            let body: Value = serde_json::from_str(&read.entry.body).expect("JSON");
            let signer = signers.iter().find(|one| one.keys.id() == read.by);
            let signed = before.sign(
                &read.change,
                &signer.expect("a known signer").keys,
                body["at"].as_u64().expect("time"),
            );
            assert_eq!(signed, read.entry, "{} {n}", good["name"]);
        }
    }
}

#[test]
fn a_server_can_leave_and_a_device_says_who_let_it_in() {
    let (phone, server) = (known("phone"), known("server"));
    let mut list = household();
    assert_eq!(list.added_by(server.keys.id()), Some(phone.keys.id()));
    extend(
        &mut list,
        &Change::Remove(vec![server.keys.id().to_owned()]),
        &server,
    );
    assert!(list.device(server.keys.id()).is_none());
    assert_eq!(list.added_by(server.keys.id()), Some(phone.keys.id()));
}

#[test]
fn whom_a_device_let_in_goes_on_past_one_that_left_and_ends_at_this_one() {
    let id = |name| known(name).device.id;
    let add = |name| Change::Add(known(name).device);
    let mut list = household();
    // The computer let the tablet in and left, and the tablet let in one more.
    extend(&mut list, &add("tablet"), &known("computer"));
    extend(&mut list, &add("stranger"), &known("tablet"));
    let gone = Change::Remove(vec![id("computer")]);
    extend(&mut list, &gone, &known("phone"));
    let all = [id("server"), id("tablet"), id("stranger")];
    assert_eq!(list.let_in_by(&id("phone"), "nobody"), all);
    assert_eq!(list.let_in_by(&id("phone"), &id("tablet")), [id("server")]);
    assert_eq!(list.let_in_by(&id("tablet"), "nobody"), [id("stranger")]);
    assert!(list.let_in_by(&id("stranger"), "nobody").is_empty());
}
