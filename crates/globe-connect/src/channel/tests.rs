use super::*;
use crate::{
    list::Change,
    testing::{Known, extend, folder, household, known},
};
use serde_json::json;
use std::{collections::VecDeque, fs};

/// Two ends, and the messages between them.
struct Pair {
    opener: Channel,
    computer: Channel,
}

fn open(opener: &Known, computer: &Known, theirs: &List, ours: &List) -> Result<Opened, Broken> {
    let (opening, one) = Opener::new(theirs, &opener.keys, computer.keys.id())?;
    let (answering, two) = Computer::new(ours, &computer.keys, &one)?;
    let (opener_end, three, entries) = opening.finish(&two, theirs, &opener.keys)?;
    let (computer_end, claim) = answering.finish(&three)?;
    let pair = Pair {
        opener: opener_end,
        computer: computer_end,
    };
    Ok(Opened {
        pair,
        claim,
        entries,
    })
}

struct Opened {
    pair: Pair,
    claim: Claim,
    entries: String,
}

fn saved(_: &List) -> Result<(), Broken> {
    Ok(())
}

fn pair() -> Pair {
    let list = household();
    let opened = open(&known("phone"), &known("computer"), &list, &list).expect("open");
    let mut pair = opened.pair;
    say(&mut pair.opener, &mut pair.computer, &opened.entries);
    let first = pair.computer.text().expect("first text");
    let (device, back) = opened
        .claim
        .settle(&first, &mut list.clone(), saved)
        .expect("listed");
    assert_eq!(device.name, "Test phone");
    say(&mut pair.computer, &mut pair.opener, &back);
    let first = pair.opener.text().expect("first text");
    assert_eq!(take_first(&first, &mut list.clone()), Ok(0));
    pair
}

/// Sends a short text whole.
fn say(from: &mut Channel, to: &mut Channel, text: &str) {
    let mut rest = text.as_bytes();
    while !rest.is_empty() {
        let piece = from.piece(&mut rest).expect("seal").expect("room");
        to.receive(&piece).expect("receive");
    }
}

#[test]
fn five_megabytes_go_each_way_at_once_within_the_window() {
    let Pair {
        mut opener,
        mut computer,
    } = pair();
    let one: String = ('a'..='z').cycle().take(5 << 20).collect();
    let texts: Vec<String> = (0..5).map(|n| format!("{n}{}", &one[1..1 << 20])).collect();
    let (mut down, mut up) = (one.as_bytes(), VecDeque::from(texts.clone()));
    let mut sending = up.pop_front().expect("a text");
    let mut sent = 0;
    let (mut read_by_opener, mut read_by_computer) = (None, Vec::new());
    let mut waited = false;
    while read_by_opener.is_none() || read_by_computer.len() < texts.len() {
        while let Some(piece) = computer.piece(&mut down).expect("seal") {
            assert!(piece.len() <= MESSAGE_BYTES);
            opener.receive(&piece).expect("receive");
            if down.is_empty() {
                break;
            }
        }
        waited |= !down.is_empty();
        loop {
            let mut rest = &sending.as_bytes()[sent..];
            if rest.is_empty() {
                let Some(next) = up.pop_front() else { break };
                (sending, sent) = (next, 0);
                continue;
            }
            let Some(piece) = opener.piece(&mut rest).expect("seal") else {
                break;
            };
            sent = sending.len() - rest.len();
            computer.receive(&piece).expect("receive");
        }
        assert!(opener.held <= WINDOW && computer.held <= WINDOW);
        read_by_opener = read_by_opener.or(opener.text());
        while let Some(text) = computer.text() {
            read_by_computer.push(text);
        }
        if let Some(report) = opener.report().expect("seal") {
            computer.receive(&report).expect("receive");
        }
        if let Some(report) = computer.report().expect("seal") {
            opener.receive(&report).expect("receive");
        }
    }
    assert!(waited, "5 MB is more than the window");
    assert!(read_by_opener.as_deref() == Some(&one));
    assert!(read_by_computer == texts);
}

#[test]
fn a_reader_that_takes_nothing_stops_the_writer_and_holds_no_more_than_the_window() {
    let Pair {
        mut opener,
        mut computer,
    } = pair();
    let text = "x".repeat(5 << 20);
    let mut rest = text.as_bytes();
    // The first text, which was taken and not reported yet.
    let before = opener.held;
    while let Some(piece) = computer.piece(&mut rest).expect("seal") {
        opener.receive(&piece).expect("receive");
    }
    let sent = text.len() - rest.len();
    assert!(sent <= WINDOW && sent + PIECE_BYTES > WINDOW, "{sent}");
    assert_eq!(opener.held, before + sent);
    assert_eq!(opener.report(), Ok(None));

    // One that sends on all the same is cut off.
    computer.room = WINDOW;
    let piece = computer.piece(&mut rest).expect("seal").expect("piece");
    assert_eq!(opener.receive(&piece), Err(Broken::Rules));
}

#[test]
fn a_reader_reports_before_a_quarter_of_the_window_is_owed() {
    let Pair {
        mut opener,
        mut computer,
    } = pair();
    let text = "x".repeat(1 << 20);
    let mut rest = text.as_bytes();
    let mut owed = 0;
    while !rest.is_empty() {
        let before = rest.len();
        let piece = computer.piece(&mut rest).expect("seal").expect("room");
        opener.receive(&piece).expect("receive");
        owed += before - rest.len();
        opener.text();
        if let Some(report) = opener.report().expect("seal") {
            computer.receive(&report).expect("receive");
            owed = 0;
        }
        assert!(owed <= 256 << 10);
    }
}

#[test]
fn a_changed_repeated_or_dropped_message_ends_the_channel() {
    let sealed = |pair: &mut Pair, text: &str| {
        let piece = pair.opener.piece(&mut text.as_bytes()).expect("seal");
        piece.expect("room")
    };
    let mut changed = pair();
    let mut message = sealed(&mut changed, "stop");
    message[3] ^= 1;
    assert_eq!(changed.computer.receive(&message), Err(Broken::Sealed));

    let mut repeated = pair();
    let message = sealed(&mut repeated, "stop");
    assert_eq!(repeated.computer.receive(&message), Ok(()));
    assert_eq!(repeated.computer.receive(&message), Err(Broken::Sealed));

    let mut dropped = pair();
    sealed(&mut dropped, "one");
    let message = sealed(&mut dropped, "two");
    assert_eq!(dropped.computer.receive(&message), Err(Broken::Sealed));

    // Its own message, sent back to it.
    let mut turned = pair();
    let message = sealed(&mut turned, "stop");
    assert_eq!(turned.opener.receive(&message), Err(Broken::Sealed));

    let mut short = pair();
    assert_eq!(short.computer.receive(&[]), Err(Broken::Sealed));
}

#[test]
fn an_end_that_breaks_the_rules_is_cut_off() {
    let broken = |first: u8, rest: &[u8]| {
        let mut pair = pair();
        let message = pair.opener.seal(first, rest).expect("seal");
        pair.computer.receive(&message)
    };
    assert_eq!(broken(9, b"x"), Err(Broken::Rules));
    assert_eq!(broken(LAST, b""), Err(Broken::Rules));
    assert_eq!(broken(LAST, &[0xff, 0xfe]), Err(Broken::Rules));
    // It takes back more than the computer sent.
    assert_eq!(broken(TAKEN, &u32::MAX.to_be_bytes()), Err(Broken::Rules));
    assert_eq!(broken(TAKEN, &[0, 0, 1]), Err(Broken::Rules));

    let mut large = pair();
    let mut result = Ok(());
    let piece = vec![b'x'; PIECE_BYTES];
    while result.is_ok() {
        let message = large.opener.seal(MORE, &piece).expect("seal");
        result = large.computer.receive(&message);
        assert_eq!(large.computer.text(), None);
        let _ = large.computer.report().expect("seal");
    }
    assert_eq!(result, Err(Broken::TooLarge));
}

#[test]
fn only_the_listed_computer_can_answer() {
    let (phone, computer, server) = (known("phone"), known("computer"), known("server"));
    let list = household();
    // Another device on the list takes the stream, as the relay could arrange.
    let (_, one) = Opener::new(&list, &phone.keys, computer.keys.id()).expect("open");
    let prologue = prologue(&list, computer.keys.id()).expect("prologue");
    let mut other = noise(&server.keys, &prologue, None, None).expect("noise");
    assert_eq!(read(&mut other, &one), Err(Broken::Sealed));
    // The same devices, on another list.
    let mut again = List::default();
    extend(&mut again, &Change::Add(computer.device.clone()), &computer);
    let answered = Computer::new(&again, &computer.keys, &one);
    assert_eq!(answered.err(), Some(Broken::Sealed));
    // A device that is not on the list can't be opened at all.
    let stranger = known("stranger");
    let opened = Opener::new(&list, &phone.keys, stranger.keys.id());
    assert_eq!(opened.err(), Some(Broken::NotListed));
}

fn settled(opener: &Known, theirs: &List, ours: &mut List) -> Result<(Device, String), Broken> {
    let mut opened = open(opener, &known("computer"), theirs, ours)?;
    let pair = &mut opened.pair;
    say(&mut pair.opener, &mut pair.computer, &opened.entries);
    let text = pair.computer.text().expect("first text");
    opened.claim.settle(&text, ours, saved)
}

#[test]
fn a_stranger_a_server_and_a_wrong_key_are_refused() {
    let mut list = household();
    let before = list.clone();
    let not_listed = Some(Broken::NotListed);
    assert_eq!(
        settled(&known("stranger"), &before, &mut list).err(),
        not_listed
    );
    assert_eq!(
        settled(&known("server"), &before, &mut list).err(),
        not_listed
    );
    // It says that it is the phone, and proves another key.
    let (phone, stranger) = (known("phone"), known("stranger"));
    let mixed = Known {
        device: phone.device,
        keys: Keys::from_secrets([1; 32], *stranger.keys.channel_secret()),
    };
    let mut opened = open(&mixed, &known("computer"), &before, &before).expect("open");
    opened.claim.hello.id = known("phone").keys.id().to_owned();
    assert_eq!(
        opened.claim.settle(&opened.entries, &mut list, saved).err(),
        not_listed
    );
    assert!(!opened.claim.is_listed(&list));
}

#[test]
fn the_side_that_is_behind_gets_what_it_misses() {
    let (phone, tablet) = (known("phone"), known("tablet"));
    let old = household();
    let mut new = old.clone();
    extend(&mut new, &Change::Add(tablet.device.clone()), &phone);

    // The computer is behind. It learns of the tablet from the tablet.
    let mut computers = old.clone();
    let mut kept = 0;
    let mut opened = open(&tablet, &known("computer"), &new, &old).expect("open");
    let pair = &mut opened.pair;
    say(&mut pair.opener, &mut pair.computer, &opened.entries);
    let text = pair.computer.text().expect("first text");
    let save = |list: &List| {
        kept = list.entries().len();
        Ok(())
    };
    let (device, back) = opened
        .claim
        .settle(&text, &mut computers, save)
        .expect("listed");
    assert_eq!((device.name.as_str(), kept), ("Test tablet", 4));
    assert_eq!(back, r#"{"entries":[]}"#);

    // If it can't save that, nobody comes in.
    let mut unsaved = old.clone();
    let failed = opened
        .claim
        .settle(&text, &mut unsaved, |_| Err(Broken::Rules));
    assert_eq!(failed.err(), Some(Broken::Rules));
    assert_eq!(unsaved.entries().len(), 3);

    // The opener is behind.
    let (_, back) = settled(&phone, &old, &mut new.clone()).expect("listed");
    let mut phones = old.clone();
    assert_eq!(take_first(&back, &mut phones), Ok(1));
    assert_eq!(phones.first(), new.first());
    assert!(phones.device(tablet.keys.id()).is_some());

    // The opener does not know yet that it was removed, or brings the news.
    let mut without = new.clone();
    let gone = Change::Remove(tablet.keys.id().to_owned());
    extend(&mut without, &gone, &phone);
    let refused = settled(&tablet, &new, &mut without.clone());
    assert_eq!(refused.err(), Some(Broken::NotListed));
    let mut computers = new.clone();
    let refused = settled(&tablet, &without, &mut computers);
    assert_eq!(refused.err(), Some(Broken::NotListed));
    assert!(
        computers.device(tablet.keys.id()).is_none(),
        "it stays saved"
    );
    assert_eq!(
        take_first(&refusal(), &mut phones).err(),
        Some(Broken::NotListed)
    );
}

#[test]
fn two_lists_that_differ_never_meet() {
    let (phone, tablet) = (known("phone"), known("tablet"));
    let same = household();
    let (mut one, mut two) = (same.clone(), same.clone());
    extend(&mut one, &Change::Add(tablet.device), &phone);
    extend(&mut two, &Change::Add(known("stranger").device), &phone);
    // The opener sees it, and says nothing.
    assert_eq!(settled(&phone, &two, &mut one).err(), Some(Broken::Differs));
    // The computer sees it when it has more.
    extend(
        &mut one,
        &Change::Remove(known("server").keys.id().to_owned()),
        &phone,
    );
    assert_eq!(settled(&phone, &two, &mut one).err(), Some(Broken::Differs));
}

/// Writes one session down while both ends run it.
struct Recording {
    opener: Channel,
    computer: Channel,
    messages: Vec<Value>,
}

impl Recording {
    fn seal(&mut self, from: &str, first: u8, rest: &[u8]) {
        let (writer, reader) = match from {
            "opener" => (&mut self.opener, &mut self.computer),
            _ => (&mut self.computer, &mut self.opener),
        };
        let message = writer.seal(first, rest).expect("seal");
        if first != TAKEN {
            writer.room -= rest.len();
        }
        reader.receive(&message).expect("receive");
        self.messages.push(json!({
            "from": from, "first": first, "rest": encode(rest), "message": encode(&message),
        }));
    }
}

const COMPUTER_HELLO: &str = r#"{"type":"hello","protocol":{"min":1,"max":1},"host":{"id":"host-7f3a9c","name":"Büro 💻"},"globe":"0.1.0","features":[]}"#;

/// One whole session with fixed keys, checked by both ends as it is written.
fn session(name: &str, opener: &str, theirs: &List, ours: &List) -> Value {
    let (device, computer) = (known(opener), known("computer"));
    let (one_time, answer_time) = ([0x11; 32], [0x22; 32]);
    let to = computer.keys.id();
    let (opening, one) = Opener::with(theirs, &device.keys, to, Some(one_time)).expect("one");
    let (answering, two) =
        Computer::with(ours, &computer.keys, &one, Some(answer_time)).expect("two");
    let payload_two = serde_json::to_string(&Latest::of(ours).expect("latest")).expect("json");
    let (opener_end, three, first) = opening.finish(&two, theirs, &device.keys).expect("three");
    let payload_three = serde_json::to_string(&Hello {
        id: device.keys.id().into(),
        latest: Latest::of(theirs).expect("latest"),
    });
    let (computer_end, claim) = answering.finish(&three).expect("finish");
    let handshake = json!([
        { "from": "opener", "payload": "", "message": encode(&one) },
        { "from": "computer", "payload": payload_two, "message": encode(&two) },
        { "from": "opener", "payload": payload_three.expect("json"), "message": encode(&three) },
    ]);
    let mut recording = Recording {
        opener: opener_end,
        computer: computer_end,
        messages: Vec::new(),
    };
    recording.seal("opener", LAST, first.as_bytes());
    let settled = claim.settle(&first, &mut ours.clone(), saved);
    let back = settled.as_ref().map_or_else(|_| refusal(), |s| s.1.clone());
    recording.seal("computer", LAST, back.as_bytes());
    if settled.is_ok() {
        // In three pieces, the second cut inside a letter and the third inside
        // a picture. Then a report of what was taken, and an answer.
        let hello = COMPUTER_HELLO.as_bytes();
        let letter = COMPUTER_HELLO.find('ü').expect("letter") + 1;
        let picture = COMPUTER_HELLO.find('💻').expect("picture") + 2;
        recording.seal("computer", MORE, &hello[..letter]);
        recording.seal("computer", MORE, &hello[letter..picture]);
        recording.seal("computer", LAST, &hello[picture..]);
        let taken = (back.len() + hello.len()) as u32;
        recording.seal("opener", TAKEN, &taken.to_be_bytes());
        let ping = r#"{"id":"00000000-0000-4000-8000-000000000024","op":"ping"}"#;
        recording.seal("opener", LAST, ping.as_bytes());
    }
    json!({
        "name": name,
        "opener": opener,
        "computer": "computer",
        "openerEphemeral": encode(&one_time),
        "computerEphemeral": encode(&answer_time),
        "prologue": prologue(ours, to).expect("prologue"),
        "openerList": values(theirs.entries()),
        "computerList": values(ours.entries()),
        "handshake": handshake,
        "messages": recording.messages,
    })
}

/// Messages that an opener has to refuse in place of the next one, after the
/// first `after` messages of that part of the first session.
fn bad(session: &Value) -> Value {
    let at = |part: &str, n: usize| session[part][n]["message"].as_str().expect("message");
    let changed = |text: &str| {
        let mut bytes = crate::bytes::decode_any(text).expect("bytes");
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        encode(&bytes)
    };
    json!([
        { "name": "a changed byte in the answer", "part": "handshake", "after": 1,
          "message": changed(at("handshake", 1)) },
        { "name": "the opener's own message as the answer", "part": "handshake", "after": 1,
          "message": at("handshake", 0) },
        { "name": "a changed byte", "part": "messages", "after": 1,
          "message": changed(at("messages", 1)) },
        { "name": "a message again", "part": "messages", "after": 2,
          "message": at("messages", 1) },
        { "name": "a message left out", "part": "messages", "after": 2,
          "message": at("messages", 3) },
        { "name": "the opener's own message sent back", "part": "messages", "after": 1,
          "message": at("messages", 0) },
    ])
}

/// The phone app checks its own channel against this file. After a change that
/// is meant, write it again with `GLOBE_WRITE_FIXTURES=1`.
#[test]
fn the_channel_still_makes_the_bytes_of_the_fixture() {
    let (phone, tablet) = (known("phone"), known("tablet"));
    let three = household();
    let mut four = three.clone();
    extend(&mut four, &Change::Add(tablet.device.clone()), &phone);
    let mut five = four.clone();
    let gone = Change::Remove(tablet.keys.id().to_owned());
    extend(&mut five, &gone, &phone);
    let sessions = [
        session("the same list", "phone", &three, &three),
        session("the computer is behind", "tablet", &four, &three),
        session("the opener is behind", "phone", &three, &five),
        session("the opener was removed", "tablet", &four, &five),
        session("a server opens", "server", &three, &three),
    ];
    let file = json!({
        "about": "Written by crates/globe-connect/src/channel/tests.rs. The devices are in \
                  devices.json. Every key here is made up.",
        "bad": bad(&sessions[0]),
        "sessions": sessions,
    });
    let text = serde_json::to_string_pretty(&file).expect("json") + "\n";
    let path = folder().join("channel.json");
    if std::env::var_os("GLOBE_WRITE_FIXTURES").is_some() {
        fs::write(&path, &text).expect("write");
    }
    assert!(
        fs::read_to_string(&path).is_ok_and(|saved| saved == text),
        "the channel no longer makes the bytes of channel.json"
    );
}
