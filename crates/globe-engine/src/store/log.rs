//! The events of a thread that its snapshot does not hold yet, one to a line.
use globe_core::session::{Ask, Command, Decision, Event, Session};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// An event with the number the session gives it.
#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub(super) seq: u64,
    event: Event,
}

impl Row {
    /// Leaves out what may be allowed for a session. That ends with the agent's
    /// process, so nothing about it goes on disk.
    pub fn new(seq: u64, mut event: Event) -> Self {
        match &mut event {
            Event::RequestOpened {
                ask: Ask::Permission { grants, .. },
                ..
            }
            | Event::Sent(Command::Answer {
                decision: Decision::AllowForSession { grants, .. },
                ..
            }) => grants.clear(),
            _ => {}
        }
        Self { seq, event }
    }
}

/// The lines of these rows.
pub(super) fn lines(rows: &[Row]) -> serde_json::Result<Vec<u8>> {
    let mut lines = Vec::new();
    for row in rows {
        serde_json::to_writer(&mut lines, row)?;
        lines.push(b'\n');
    }
    Ok(lines)
}

/// What a log turned out to hold.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Found {
    /// Where the last complete line ends. A crash can cut the one after it short.
    pub length: usize,
    /// Some lines could not be used, so the file must not be thrown away.
    pub damaged: bool,
}

/// Applies a log to the snapshot it belongs to.
///
/// Sequence numbers have no gaps, so a line that can't be read still has a
/// number, and an [`Event::Unrecognized`] takes its place. Without it, the
/// numbers would fall behind, and a later log would repeat text.
///
/// A line that is further ahead than that explains does not belong to this
/// snapshot. Nothing from there on is applied.
pub(super) fn replay(session: &mut Session, log: &[u8]) -> Found {
    #[derive(Deserialize)]
    struct Line<'a> {
        seq: u64,
        #[serde(borrow)]
        event: &'a RawValue,
    }
    fn unreadable(session: &mut Session) {
        let kind = "saved event".into();
        session.apply(Event::Unrecognized { kind });
    }

    let length = log.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let mut damaged = false;
    // The last number that a line gave, and how many lines after it gave none.
    let mut last = None;
    let mut unnumbered = 0;
    for line in log[..length].split_inclusive(|b| *b == b'\n') {
        let Ok(line) = serde_json::from_slice::<Line>(line) else {
            damaged = true;
            unnumbered += 1;
            continue;
        };
        let missing = line.seq.saturating_sub(session.event_count());
        if missing > unnumbered {
            damaged = true;
            last = None;
            break;
        }
        last = Some(line.seq);
        unnumbered = 0;
        let event = serde_json::from_str(line.event.get()).ok();
        damaged |= event.is_none();
        if line.seq < session.event_count() {
            continue;
        }
        while session.event_count() < line.seq {
            unreadable(session);
        }
        match event {
            Some(event) => {
                session.apply(event);
            }
            None => unreadable(session),
        }
    }
    // Without any number, nothing says whether the snapshot has these already.
    if let Some(last) = last {
        while session.event_count() <= last + unnumbered {
            unreadable(session);
        }
    }
    Found { length, damaged }
}

#[cfg(test)]
mod tests {
    use super::{Found, Row, lines, replay};
    use globe_core::session::{BlockKind, Command, Event, ItemContent, Session};

    fn delta(text: &str) -> Event {
        Event::BlockDelta {
            block: serde_json::from_str("0").unwrap(),
            text: text.into(),
        }
    }

    /// A snapshot of three events, and a log in which `A`, `B` and `C` follow.
    fn fixture() -> (Session, [String; 3]) {
        let mut session = Session::new();
        session.apply(Event::Sent(Command::Prompt("Spell it".into())));
        session.apply(Event::ProcessStarted);
        session.apply(Event::BlockStarted {
            block: serde_json::from_str("0").unwrap(),
            kind: BlockKind::Text,
        });
        assert_eq!(session.event_count(), 3);
        let mut seq = 2;
        let rows = ["A", "B", "C"].map(|text| {
            seq += 1;
            String::from_utf8(lines(&[Row::new(seq, delta(text))]).unwrap()).unwrap()
        });
        (session, rows)
    }

    fn text(session: &Session) -> String {
        match &session.turns()[0].items[0].content {
            ItemContent::Text(text) => text.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// Replays the log, then replays it again over the result, as after a crash
    /// between a new snapshot and the end of its log.
    fn check(log: &str, wanted: (&str, u64, u64), found: Found) {
        let (mut session, _) = fixture();
        for _ in 0..2 {
            let result = replay(&mut session, log.as_bytes());
            assert_eq!(result, found, "{log}");
            let unrecognized = session.diagnostics().unrecognized;
            let got = (text(&session), session.event_count(), unrecognized);
            assert_eq!(got, (wanted.0.to_owned(), wanted.1, wanted.2), "{log}");
        }
    }

    #[test]
    fn every_kind_of_damage_gives_the_text_and_the_number_the_design_names() {
        let (_, [a, b, c]) = fixture();
        let kept = |log: &str, damaged| Found {
            length: log.len(),
            damaged,
        };
        let whole = format!("{a}{b}{c}");
        check(&whole, ("ABC", 6, 0), kept(&whole, false));

        // The crash interrupted the append of C.
        let cut = format!("{a}{b}{}", &c[..c.len() / 2]);
        let two = kept(&format!("{a}{b}"), false);
        check(&cut, ("AB", 5, 0), two);

        // B's event is from a later build. Its number is readable.
        let later = format!("{a}{}{c}", b.replace("BlockDelta", "BlockSung"));
        check(&later, ("AC", 6, 1), kept(&later, true));

        let noise = "\u{fffd}not a row\n";
        let middle = format!("{a}{noise}{c}");
        check(&middle, ("AC", 6, 1), kept(&middle, true));

        let end = format!("{a}{b}{noise}");
        check(&end, ("AB", 6, 1), kept(&end, true));

        // B never got there, or C belongs to a later snapshot.
        let gap = format!("{a}{c}");
        check(&gap, ("A", 4, 0), kept(&gap, true));
        let far = format!("{a}{}", c.replace("\"seq\":5", "\"seq\":5000000000000"));
        check(&far, ("A", 4, 0), kept(&far, true));

        // Nothing says which numbers these had.
        let none = format!("{noise}{noise}");
        check(&none, ("", 3, 0), kept(&none, true));
        check("", ("", 3, 0), kept("", false));
    }

    #[test]
    fn rows_the_snapshot_has_already_are_not_applied_twice() {
        let (mut session, [a, b, c]) = fixture();
        session.apply(delta("A"));
        session.apply(delta("B"));
        replay(&mut session, format!("{a}{b}{c}").as_bytes());
        assert_eq!(text(&session), "ABC");
        assert_eq!(session.event_count(), 6);
    }
}
