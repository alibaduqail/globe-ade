//! From the sign-in in a browser to a list that this device is on.

use super::{
    Ask, CANNOT_REACH, NOT_CONNECTED, NOT_INVITED, Next, State, Woken, Worker, name_of, pause,
};
use globe_connect::{
    Control, Keys, Members, Refused,
    join::{Failed, Joiner, Joining},
    list::{Change, Device as Listed, Entry, Kind, List, Problem, values},
    relay::{Message as ToRelay, Said, Ticket, now},
};
use globe_remote::one_line;
use serde_json::Value;
use std::time::{Duration, Instant};

/// How often to ask the relay whether the person has signed in.
const ASK_AGAIN: Duration = Duration::from_secs(2);
/// A ticket ends 15 minutes after the sign-in starts, which may take a moment.
const SIGN_IN: Duration = Duration::from_secs(if cfg!(feature = "test-support") {
    15
} else {
    20 * 60
});
const ENDED: &str = "The sign-in ran out. Sign in again.";
const TOO_MANY: &str = "Too many requests to join. Try again later.";
const NO_SERVER_FIRST: &str = "Sign in on your phone or your computer first.";

/// Joining, up to the list that this device is on.
struct Arrival {
    keys: Keys,
    device: Listed,
    joiner: Joiner,
    /// The account and its name, once the relay has said them.
    account: Option<(String, String)>,
    /// What the relay says is the list. Nothing is checked against the codes
    /// yet, so it is good for a name to show and no more.
    theirs: List,
    /// The first entry of an empty list, once it was sent.
    first: Option<Entry>,
}

/// What joining came to.
enum Arrived {
    NotYet,
    Joined(List),
    Failed(&'static str),
}

const FIRST: u64 = 1;
const AGAIN: u64 = 2;

fn why_not(problem: Problem) -> &'static str {
    match problem {
        Problem::Newer => {
            "One of your devices has a newer Globe. Update Globe on this computer, then sign in \
             again."
        }
        _ => "Globe Connect sent a device list that isn’t right. Sign in again.",
    }
}

fn why_failed(failed: Failed) -> &'static str {
    match failed {
        Failed::CodesDiffer => {
            "The codes were different, so this computer didn’t join. If you approved it on the \
             other device, remove it there. Then sign in again."
        }
        Failed::Refused => "The other device refused. Sign in again if that was a mistake.",
        Failed::NotApproved => {
            "This computer was added by a device whose code you haven’t seen, so it didn’t join. \
             Remove it on your other devices, then sign in again."
        }
        Failed::List(problem) => why_not(problem),
    }
}

impl Arrival {
    fn new(kind: Kind, name: String) -> std::io::Result<Self> {
        let keys = Keys::new()?;
        let device = Listed {
            id: keys.id().into(),
            channel: keys.channel().into(),
            kind,
            name,
        };
        Ok(Self {
            joiner: Joiner::new(device.clone()),
            keys,
            device,
            account: None,
            theirs: List::default(),
            first: None,
        })
    }

    /// Makes this device the first one.
    fn begin(&mut self, control: &mut Control) -> Arrived {
        if self.device.kind == Kind::Server {
            return Arrived::Failed(NO_SERVER_FIRST);
        }
        let add = Change::Add(self.device.clone());
        // After a lost connection it is the same one again.
        let sign = || List::default().sign(&add, &self.keys, now());
        let entry = self.first.get_or_insert_with(sign).clone();
        control.send(&ToRelay::Append { id: FIRST, entry });
        Arrived::NotYet
    }

    fn send(control: &mut Control, messages: std::io::Result<Vec<ToRelay>>) -> Arrived {
        let Ok(messages) = messages else {
            return Arrived::Failed("This computer gave Globe no random numbers. Try again.");
        };
        for message in &messages {
            control.send(message);
        }
        Arrived::NotYet
    }

    fn hello(&mut self, control: &mut Control, entries: &[Value]) -> Arrived {
        if entries.is_empty() {
            return self.begin(control);
        }
        self.theirs = match List::check(entries) {
            Ok(list) => list,
            Err(problem) => return Arrived::Failed(why_not(problem)),
        };
        // An answer that was lost with the last connection.
        if self.first.is_some() && self.theirs.entries().first() == self.first.as_ref() {
            return Arrived::Joined(self.theirs.clone());
        }
        if self.theirs.added_by(&self.device.id).is_some() {
            self.joiner.listed(entries);
            return Arrived::NotYet;
        }
        match self.joiner.start() {
            Ok(messages) if messages.is_empty() => {
                Arrived::Failed("That took too many tries. Sign in again.")
            }
            messages => Self::send(control, messages),
        }
    }

    /// Takes a message of the relay. `None` if the connection is of no more use.
    fn heard(&mut self, control: &mut Control, said: Said) -> Option<Arrived> {
        Some(match said {
            Said::Hello {
                account,
                who,
                entries,
            } => {
                self.account = Some((account, who));
                self.hello(control, &entries)
            }
            Said::Answer {
                round,
                nonce,
                first,
                by,
            } => Self::send(control, self.joiner.answered(round, &nonce, &first, &by)),
            Said::Refused => {
                self.joiner.refused();
                Arrived::NotYet
            }
            Said::Entries { entries } => {
                self.joiner.listed(&entries);
                Arrived::NotYet
            }
            Said::Done { id: FIRST, .. } => {
                let first = values(self.first.as_slice());
                List::check(&first).map_or(Arrived::NotYet, Arrived::Joined)
            }
            Said::Done { id: AGAIN, .. } => self.begin(control),
            Said::Error { code, .. } if code == "too_many" => Arrived::Failed(TOO_MANY),
            // Such as a list that another device began just now. The next hello
            // has it.
            Said::Error { .. } | Said::Gone => return None,
            _ => Arrived::NotYet,
        })
    }

    /// What to show, once the relay has said hello.
    fn state(&self) -> Result<State, Arrived> {
        let name = |by: &str| name_of(&self.theirs, by);
        Ok(match self.joiner.status() {
            Joining::Waiting => State::Waiting,
            Joining::Compare {
                round,
                code,
                by,
                approved,
            } => State::Compare {
                round,
                code,
                by: name(&by),
                approved,
            },
            Joining::Confirmed { code, by } => State::Confirmed {
                code,
                by: name(&by),
            },
            Joining::Joined(list) => return Err(Arrived::Joined(list)),
            Joining::Failed(failed) => return Err(Arrived::Failed(why_failed(failed))),
        })
    }
}

impl Worker {
    pub(super) async fn sign_in(&mut self) -> Next {
        let Some(relay) = self.setup.relay.clone() else {
            return Next::Rest;
        };
        if self.setup.membership().is_err() {
            return self.give_up("Globe couldn’t verify its private Connect folder. Repair or move it, then sign in again.");
        }
        self.forget();
        let made = Ticket::new().and_then(|ticket| {
            let (kind, name) = (self.setup.kind, self.setup.name.clone());
            Ok((ticket, Arrival::new(kind, name)?))
        });
        let Ok((ticket, mut arrival)) = made else {
            return self.give_up("This computer gave Globe no random numbers. Try again.");
        };
        self.state = State::SigningIn {
            link: relay.sign_in_page(&ticket, &self.setup.name),
        };
        let ends = Instant::now() + SIGN_IN;
        let (at, ticket) = (&relay, &ticket);
        let dial = |wait| {
            Box::pin(async move {
                pause(wait).await;
                globe_connect::sign_in(at, ticket).await
            })
        };
        let mut dialing = dial(Duration::ZERO);
        let mut control: Option<Control> = None;
        loop {
            if let Some((_, who)) = &arrival.account {
                // So that a person sees at once that it is somebody else's.
                self.who = Some(one_line(who));
                match arrival.state() {
                    Ok(state) => self.state = state,
                    Err(arrived) => return self.arrived(arrival, arrived),
                }
            }
            let woken = match &mut control {
                Some(control) => self.or(control.next()).await.map(Ok),
                None => self.or(&mut dialing).await.map(Err),
            };
            match woken {
                Woken::Done(Err(Ok(opened))) => {
                    self.notice = None;
                    control = Some(opened);
                }
                Woken::Done(Err(Err(Refused::NotInvited))) => return self.give_up(NOT_INVITED),
                Woken::Done(Err(Err(why))) => {
                    let over = why == Refused::NotSignedIn && arrival.account.is_some();
                    if over || Instant::now() >= ends {
                        return self.give_up(ENDED);
                    }
                    let away = why == Refused::Unreachable;
                    self.notice = away.then(|| CANNOT_REACH.into());
                    dialing = dial(ASK_AGAIN);
                }
                Woken::Done(Ok(said)) => {
                    let heard = said.zip(control.as_mut());
                    match heard.and_then(|(said, control)| arrival.heard(control, said)) {
                        Some(Arrived::NotYet) => {}
                        Some(arrived) => return self.arrived(arrival, arrived),
                        None => {
                            control = None;
                            dialing = dial(ASK_AGAIN);
                        }
                    }
                }
                Woken::Asked(Ask::Cancel) => {
                    self.forget();
                    return Next::Rest;
                }
                Woken::Asked(Ask::CodesMatch(round)) => arrival.joiner.confirm(round),
                Woken::Asked(Ask::CodesDiffer) => arrival.joiner.differ(),
                Woken::Asked(Ask::StartAgain) => match &mut control {
                    _ if self.setup.kind == Kind::Server => {
                        self.notice = Some(NO_SERVER_FIRST.into());
                    }
                    Some(control) if arrival.account.is_some() => {
                        control.send(&ToRelay::StartAgain { id: AGAIN });
                    }
                    _ => self.notice = Some(NOT_CONNECTED.into()),
                },
                Woken::Asked(_) | Woken::Changed => {}
                Woken::Stop(done) => return Next::Stop(done),
            }
        }
    }

    /// Joining is over, one way or the other.
    fn arrived(&mut self, arrival: Arrival, arrived: Arrived) -> Next {
        let list = match arrived {
            Arrived::Joined(list) => list,
            Arrived::Failed(why) => return self.give_up(why),
            Arrived::NotYet => return Next::Rest,
        };
        let (account, who) = arrival.account.unwrap_or_default();
        let kept = self.setup.membership()
            .and_then(|folder| Members::join(&folder, arrival.keys, account, who, list))
            .map_err(|error| {
                format!(
                    "Globe couldn’t save what this computer keeps for Globe Connect, so it didn’t join: \
                     {}. Remove it on your other devices, then sign in again.",
                    error.kind()
                )
            })
            .and_then(|members| self.keep(members));
        match kept {
            Ok(()) => Next::Serve,
            Err(why) => self.give_up(&why),
        }
    }
}
