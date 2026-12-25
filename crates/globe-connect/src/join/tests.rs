use super::*;
use crate::{
    list::{Entry, values},
    testing::{Known, extend, fixture, household, known},
};

#[test]
fn the_codes_are_those_of_the_phone() {
    let joins: Value = fixture("joins.json");
    for round in joins["rounds"].as_array().expect("rounds") {
        let device = read_device(&round["device"]).expect("device");
        let text = |field: &str| round[field].as_str().expect("text");
        let nonce = |field| decode::<32>(text(field)).expect("nonce");
        let (n, a) = (nonce("nonceN"), nonce("nonceA"));
        assert_eq!(commit(&n, &device).as_deref(), Some(text("commit")));
        let code = code(&n, &a, &device, text("approver"), text("first"));
        assert_eq!(code.as_deref(), Some(text("code")), "{}", round["name"]);
    }
}

fn approver(name: &str, list: &List) -> Approver {
    Approver::new(known(name).keys.id(), list.first().expect("a list"))
}

/// Hands N's messages to A, as the relay does.
fn pass(messages: &[Message], to: &mut Approver) {
    for message in messages {
        match message {
            Message::Join {
                round,
                device,
                commit,
            } => to.asked(7, *round, &serde_json::json!(device), commit),
            Message::Reveal { round, nonce } => to.revealed(7, *round, nonce),
            _ => panic!("N sends nothing else"),
        }
    }
}

/// A opens the request, and N answers with its nonce.
fn compare(n: &mut Joiner, a: &mut Approver, by: &str) {
    let answer = a.open(7).expect("random").expect("a request to open");
    let Message::Answer {
        round,
        nonce,
        first,
        ..
    } = answer
    else {
        panic!("not an answer");
    };
    let id = known(by).keys.id().to_owned();
    let messages = n.answered(round, &nonce, &first, &id).expect("random");
    pass(&messages, a);
}

fn shown(n: &Joiner) -> (u64, String, bool) {
    match n.status() {
        Joining::Compare {
            round,
            code,
            approved,
            ..
        } => (round, code, approved),
        _ => panic!("no code"),
    }
}

fn started() -> (Joiner, Approver, List) {
    let list = household();
    let mut n = Joiner::new(known("tablet").device);
    let mut a = approver("phone", &list);
    pass(&n.start().expect("random"), &mut a);
    (n, a, list)
}

fn append(list: &List, a: &Approver, by: &Known) -> Vec<Value> {
    let change = a.approve(7).expect("a code");
    let mut list = list.clone();
    extend(&mut list, &change, by);
    values(list.entries())
}

#[test]
fn both_screens_show_the_same_code_and_the_person_decides() {
    let (mut n, mut a, list) = started();
    assert!(matches!(n.status(), Joining::Waiting));
    assert!(a.approve(7).is_none(), "no code was shown");
    compare(&mut n, &mut a, "phone");
    let (round, code, approved) = shown(&n);
    assert!(!approved);
    assert_eq!(a.requests()[0].code.as_deref(), Some(code.as_str()));

    // Approved before the person looked at this screen.
    let entries = append(&list, &a, &known("phone"));
    n.listed(&entries);
    assert_eq!(shown(&n), (round, code, true));
    n.confirm(round);
    let Joining::Joined(joined) = n.status() else {
        panic!("not joined");
    };
    assert_eq!(joined.devices().len(), 4);
}

#[test]
fn a_confirmed_code_ends_the_guessing() {
    let (mut n, mut a, list) = started();
    compare(&mut n, &mut a, "phone");
    n.confirm(shown(&n).0);
    assert!(matches!(n.status(), Joining::Confirmed { .. }));
    let mut other = approver("computer", &list);
    let first = list.first().expect("first").to_owned();
    let id = known("computer").keys.id().to_owned();
    let more = n.answered(2, &encode(&[1; 32]), &first, &id);
    assert!(more.expect("random").is_empty());
    assert!(other.open(7).expect("random").is_none());

    // Another device that the relay made up can't use that word of the person.
    let mut n = Joiner::new(known("tablet").device);
    let mut a = approver("phone", &list);
    pass(&n.start().expect("random"), &mut a);
    compare(&mut n, &mut a, "phone");
    let mut b = approver("computer", &list);
    // N has asked for round 2 by now. The relay shows it to B only.
    b.requests
        .insert(7, a.requests.remove(&7).expect("request"));
    b.close(7);
    compare(&mut n, &mut b, "computer");
    n.confirm(1);
    n.listed(&append(&list, &b, &known("computer")));
    let (round, _, approved) = shown(&n);
    assert_eq!(
        (round, approved),
        (2, true),
        "it asks about that code again"
    );
}

#[test]
fn a_refused_request_stays_away() {
    let (mut n, mut a, _) = started();
    let next = n.next().expect("random");
    assert!(matches!(a.refuse(7), Message::Refuse { join: 7 }));
    // A round that was on its way when the person refused.
    pass(&next, &mut a);
    assert!(a.requests().is_empty());
}

#[test]
fn a_list_that_nobody_showed_a_code_for_is_refused() {
    let refused = |entries: &dyn Fn(&List, &Approver) -> Vec<Value>| {
        let (mut n, mut a, list) = started();
        compare(&mut n, &mut a, "phone");
        n.confirm(shown(&n).0);
        n.listed(&entries(&list, &a));
        match n.status() {
            Joining::Failed(why) => why,
            _ => panic!("it was taken"),
        }
    };
    let (phone, computer) = (known("phone"), known("computer"));
    // Signed by another device than the one with the code.
    let other = refused(&|list, a| append(list, a, &computer));
    assert_eq!(other, Failed::NotApproved);
    // Without this device.
    let without = refused(&|list, _| values(list.entries()));
    assert_eq!(without, Failed::NotApproved);
    // Added under another name, or as another kind.
    for changed in [
        Device {
            name: "Tablet".into(),
            ..known("tablet").device
        },
        Device {
            kind: Kind::Server,
            ..known("tablet").device
        },
        Device {
            channel: known("stranger").device.channel,
            ..known("tablet").device
        },
    ] {
        let named = refused(&|list, _| {
            let mut list = list.clone();
            extend(&mut list, &Change::Add(changed.clone()), &phone);
            values(list.entries())
        });
        assert_eq!(named, Failed::NotApproved);
    }
    // Added and removed again.
    let gone = refused(&|list, a| {
        let mut list = list.clone();
        extend(&mut list, &a.approve(7).expect("a code"), &phone);
        let id = known("tablet").keys.id().to_owned();
        extend(&mut list, &Change::Remove(vec![id]), &phone);
        values(list.entries())
    });
    assert_eq!(gone, Failed::NotApproved);
    // Another list of the same devices.
    let another = refused(&|_, a| {
        let mut list = List::default();
        let first = list.sign(&Change::Add(phone.device.clone()), &phone.keys, 5);
        list.merge(&values(&[first])).expect("a first entry");
        append(&list, a, &phone)
    });
    assert_eq!(another, Failed::NotApproved);
    let nothing = refused(&|_, _| values(&[] as &[Entry]));
    assert_eq!(nothing, Failed::List(Problem::Malformed));
}

#[test]
fn a_device_in_the_middle_shows_two_codes() {
    // The relay answers N itself, and asks A in the name of N with its own key.
    let (mut n, mut a, list) = started();
    let mut relay = Joiner::new(Device {
        name: "Test tablet".into(),
        ..known("stranger").device
    });
    a.requests.clear();
    pass(&relay.start().expect("random"), &mut a);
    compare(&mut relay, &mut a, "phone");
    let mine = known("stranger").keys.id().to_owned();
    let first = list.first().expect("first");
    n.answered(1, &encode(&[9; 32]), first, &mine)
        .expect("random");
    assert_ne!(Some(shown(&n).1), a.requests()[0].code);
    n.differ();
    assert!(matches!(n.status(), Joining::Failed(Failed::CodesDiffer)));
}

#[test]
fn a_nonce_that_was_not_promised_drops_the_request() {
    let (_, mut a, _) = started();
    a.open(7).expect("random");
    a.revealed(7, 1, &encode(&[3; 32]));
    assert!(a.requests().is_empty());
}

#[test]
fn a_request_that_is_open_does_not_change_and_is_answered_once() {
    let (mut n, mut a, _) = started();
    assert!(a.open(7).expect("random").is_some());
    assert!(a.open(7).expect("random").is_none());
    // The relay sends another device under the same number.
    let other = serde_json::json!(known("stranger").device);
    a.asked(7, 2, &other, &encode(&[1; 32]));
    assert_eq!(a.requests()[0].device.name, "Test tablet");
    a.close(7);
    assert_eq!(a.requests()[0].device.name, "Stranger");

    // More requests than the relay allows are its own doing.
    for join in 100..200 {
        a.asked(join, 1, &other, &encode(&[1; 32]));
    }
    assert_eq!(a.requests().len(), REQUESTS);

    // Nobody but N counts N's rounds, and N ends them.
    let (by, first) = (known("phone").keys.id().to_owned(), encode(&[2; 32]));
    let mut asked = 1;
    loop {
        let sent = n.answered(asked, &encode(&[1; 32]), &first, &by);
        let sent = sent.expect("random");
        assert!(matches!(sent[0], Message::Reveal { .. }));
        // The same round again gets nothing.
        let again = n.answered(asked, &encode(&[2; 32]), &first, &by);
        assert!(again.expect("random").is_empty());
        if sent.len() == 1 {
            break;
        }
        asked += 1;
    }
    assert_eq!(asked, ROUNDS);
    assert!(
        n.start().expect("random").is_empty(),
        "nor does a new connection"
    );
}
