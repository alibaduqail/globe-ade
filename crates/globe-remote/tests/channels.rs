//! Phones that come through Globe Connect, against the real engine. The relay is
//! a stand-in that joins two ends and lets everybody in.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use async_io::block_on;
use common::{ALLOW, Computer, Phone, TEXT, prompt, replay};
use globe_connect::{
    Broken, Members,
    list::Change,
    testing::{Kept, Streams, extend, household, known},
};
use globe_protocol::limits::CONNECTIONS;
use globe_remote::Channels;
use serde_json::{Value, json};
use std::{sync::Arc, thread, time::Duration};

/// A computer of the household whose channels are open. Its listener is off.
struct Home {
    computer: Computer,
    kept: Kept,
    channels: Arc<Channels>,
    streams: Streams,
}

impl Home {
    fn new(script: &str) -> Self {
        let mut computer = Computer::new(script);
        computer.stop_listening();
        let mut list = household();
        extend(
            &mut list,
            &Change::Add(known("tablet").device),
            &known("phone"),
        );
        let kept = Kept::new(known("computer"), list);
        let streams = Streams::default();
        let channels = Channels::new(
            computer.engine.clone(),
            &computer.folder(),
            "Test computer".into(),
            computer.connections.clone(),
            None,
            Arc::new(streams.relay()),
            kept.members.clone(),
        );
        let channels = Arc::new(channels.unwrap());
        thread::spawn({
            let (channels, opened) = (Arc::downgrade(&channels), streams.opened.clone());
            move || {
                while let Ok(stream) = opened.recv_blocking() {
                    let Some(channels) = channels.upgrade() else {
                        return;
                    };
                    channels.answer(stream);
                }
            }
        });
        Self {
            computer,
            kept,
            channels,
            streams,
        }
    }

    fn open(&self, device: &Members) -> Result<Phone, Broken> {
        let relay = self.streams.relay();
        let opened = globe_connect::open(&relay, device, self.kept.members.id());
        block_on(opened).map(Phone::sealed)
    }

    /// Waits until these are the devices that are connected.
    fn until_connected(&self, names: &[&str]) {
        let ids = names.iter().map(|name| known(name).keys.id().to_owned());
        let wanted = ids.collect();
        let changes = self.channels.changes();
        while self.channels.connected() != wanted {
            changes.recv_blocking().unwrap();
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.channels.close();
    }
}

fn device(name: &str) -> Kept {
    let list = household();
    let mut longer = list.clone();
    extend(
        &mut longer,
        &Change::Add(known("tablet").device),
        &known("phone"),
    );
    Kept::new(known(name), longer)
}

fn id(name: &str) -> String {
    known(name).keys.id().to_owned()
}

#[test]
fn a_device_works_like_a_paired_phone_without_pairing() {
    let home = Home::new(&replay(TEXT, &[]));
    let phone = device("phone");
    let mut phone = home.open(&phone.members).unwrap();
    assert_eq!(phone.hello["type"], "hello");
    assert_eq!(phone.hello["host"]["name"], "Test computer");
    home.until_connected(&["phone"]);

    let thread = home.computer.thread().id().to_owned();
    let mut watched = phone.watch_thread(&thread, None);
    phone.result("send_prompt", prompt(&thread, "What is a git worktree?"));
    watched.until(&mut phone, |w| w.finished(1) && w.status["state"] == "done");
    assert!(watched.text().starts_with("A git worktree is a feature"));

    assert_eq!(
        phone.result("set_pinned", json!({"thread": thread, "pinned": true}))["kind"],
        "done"
    );
    let handle = home.computer.engine.thread(&thread).unwrap();
    assert!(handle.read(|t| t.summary().pinned));
    // The device gets the same worktree-only restriction as a paired phone.
    assert_eq!(
        phone.refused("list_changes", json!({"thread": thread})),
        "failed"
    );

    // It is known already, and leaves by the list.
    let keys = json!({"protocol": 1, "device": "x", "key": "0".repeat(64)});
    let pair = json!({"protocol": 1, "code": "222222222222", "name": "Test phone"});
    for (op, fields) in [("sign_in", keys), ("pair", pair), ("unpair", Value::Null)] {
        assert_eq!(phone.refused(op, fields), "invalid_message", "{op}");
    }
    assert_eq!(phone.result("ping", Value::Null)["kind"], "done");
    drop(phone);
    home.until_connected(&[]);
}

#[test]
fn both_ways_lead_to_the_same_computer_and_share_one_limit() {
    let mut home = Home::new(&replay(TEXT, &[]));
    let phone = device("phone");
    let one = home.open(&phone.members).unwrap();
    home.computer.restart_listener();
    let (paired, keys) = home.computer.pair();
    assert_eq!(paired.hello["host"]["id"], one.hello["host"]["id"]);

    let mut open: Vec<_> = (2..CONNECTIONS)
        .map(|_| home.computer.sign_in(&keys))
        .collect();
    let extra = home.open(&phone.members).unwrap();
    assert_eq!(extra.hello["error"]["code"], "too_many_connections");
    let extra = home.computer.connect();
    assert_eq!(extra.hello["error"]["code"], "too_many_connections");

    // Switching the listener off ends its phones and no channel.
    open.push(paired);
    home.computer.stop_listening();
    for mut phone in open {
        assert_eq!(phone.farewell(), None);
    }
    let mut one = one;
    assert_eq!(one.result("ping", Value::Null)["kind"], "done");
}

#[test]
fn a_removal_cuts_a_device_off_in_the_middle_of_a_turn() {
    let home = Home::new(&replay(ALLOW, &[]));
    let (phone, tablet) = (device("phone"), device("tablet"));
    let mut kept = home.open(&phone.members).unwrap();
    let mut gone = home.open(&tablet.members).unwrap();
    home.until_connected(&["phone", "tablet"]);
    let thread = home.computer.thread().id().to_owned();
    let mut watched = gone.watch_thread(&thread, None);
    gone.result("send_prompt", prompt(&thread, "Create a file"));
    let request = watched.request(&mut gone);

    home.kept.members.remove(&id("tablet"));
    let allow = json!({"thread": thread, "request": request["id"], "answer": {"kind": "allow"}});
    gone.send("answer", allow.clone());
    let farewell = gone.farewell();
    assert!(farewell.is_none() || farewell.as_deref() == Some("device_removed"));
    home.until_connected(&["phone"]);
    let refused = home.open(&tablet.members).err();
    assert_eq!(refused, Some(Broken::NotListed));

    // Its answer changed nothing, and the other device goes on.
    let mut watched = kept.watch_thread(&thread, None);
    assert_eq!(watched.request(&mut kept)["id"], request["id"]);
    kept.result("answer", allow);
    watched.until(&mut kept, |w| w.finished(1));
}

#[test]
fn switching_off_or_a_second_list_ends_every_channel_without_a_reason() {
    let home = Home::new(&replay(TEXT, &[]));
    let phone = device("phone");
    let mut one = home.open(&phone.members).unwrap();
    home.kept.members.switch(false);
    assert_eq!(one.farewell(), None);
    home.channels.close();
    assert!(home.channels.connected().is_empty());
    assert_eq!(home.open(&phone.members).err(), Some(Broken::Lost));

    home.kept.members.switch(true);
    let mut one = home.open(&phone.members).unwrap();
    // The phone signs two entries for one place.
    for name in ["phone", "server"] {
        let mut list = household();
        extend(&mut list, &Change::Remove(vec![id(name)]), &known("phone"));
        let entries = list
            .entries()
            .iter()
            .map(|entry| serde_json::to_value(entry).unwrap());
        let _ = home.kept.members.merge(&entries.collect::<Vec<_>>());
    }
    assert_eq!(one.farewell(), None);
}

#[test]
fn a_device_that_stops_reading_holds_nothing_up_and_is_dropped() {
    let home = Home::new(&common::flood());
    let (phone, tablet) = (device("phone"), device("tablet"));
    let mut slow = home.open(&phone.members).unwrap();
    let mut other = home.open(&tablet.members).unwrap();
    home.until_connected(&["phone", "tablet"]);
    let thread = home.computer.thread();
    slow.watch_thread(thread.id(), None);
    other.result("send_prompt", prompt(thread.id(), "Say a lot"));
    common::finish_with_pings(thread, &mut other, globe_protocol::limits::PING_INTERVAL);
    home.channels
        .advance(Duration::from_secs(10 + 21 * 1024 / 32));
    home.until_connected(&[]);
}

#[test]
fn a_relay_that_announces_streams_keeps_no_phone_out() {
    let mut home = Home::new(&replay(TEXT, &[]));
    home.computer.restart_listener();
    // Nobody is at the other end of these.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let relay = globe_connect::relay::Relay::at(&format!("http://127.0.0.1:{port}")).unwrap();
    let channels = Channels::new(
        home.computer.engine.clone(),
        &home.computer.folder(),
        "Test computer".into(),
        home.computer.connections.clone(),
        None,
        Arc::new(relay),
        home.kept.members.clone(),
    )
    .unwrap();
    for _ in 0..100 {
        channels.answer("AAAAAAAAAAAAAAAAAAAAAA".into());
    }
    silent.set_nonblocking(true).unwrap();
    let (mut paired, _) = home.computer.pair();
    assert_eq!(paired.result("ping", Value::Null)["kind"], "done");
    // Every one of them ends in time, or at once when it is told to.
    channels.close();
    let mut dialed = 0;
    while silent.accept().is_ok() {
        dialed += 1;
    }
    assert!(dialed <= 8, "{dialed}");
}

#[test]
fn a_large_message_ends_the_channel_with_a_reason() {
    let home = Home::new(&replay(TEXT, &[]));
    let phone = device("phone");
    let mut one = home.open(&phone.members).unwrap();
    one.send_text("x".repeat((1 << 20) + 1));
    let word = one.farewell();
    assert!(word.is_none() || word.as_deref() == Some("too_large"));
}
