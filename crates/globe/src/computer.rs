//! Another computer of the user, as its spaces and its chats see it. The shell
//! makes one for each computer of Globe Connect and tells it what it hears.
//! `docs/other-computers.md` says what the engine behind it does.

use crate::models::{self, engine::Catalog};
use globe_engine::engine::{Engine, Reach, Why};
use gpui::{App, Context, Entity, SharedString, Task};

pub(crate) struct Computer {
    /// Its id on the device list.
    pub id: String,
    /// What to call it here. Two that have one name are told apart.
    pub name: SharedString,
    /// Holds the copies of its threads.
    pub engine: Engine,
    /// The models of its agents, not of those here.
    pub catalog: Catalog,
    /// Whether Globe runs there, as far as Globe Connect knows.
    pub online: bool,
    /// This computer is connected to Globe Connect itself.
    pub connected: bool,
    /// The user switched Globe Connect off here.
    pub switched_off: bool,
    /// It isn't on the device list any more.
    pub gone: bool,
    reach: Reach,
    /// Passes on what the engine says.
    pub following: Task<()>,
}

/// Why what is shown of a computer may be old, or why nothing can be sent.
pub(crate) struct Line {
    pub text: String,
    /// The same in a few words, for beside the name.
    pub short: &'static str,
    /// Trying at once could help.
    pub retry: bool,
}

/// The models that a space can use: those of the computer its agents run on.
pub(crate) fn catalog<'a>(computer: Option<&Entity<Computer>>, cx: &'a App) -> &'a Catalog {
    match computer {
        Some(computer) => &computer.read(cx).catalog,
        None => cx.global::<models::Catalog>(),
    }
}

impl Computer {
    pub fn new(id: String, name: SharedString, engine: Engine) -> Self {
        Self {
            id,
            name,
            catalog: engine.models(),
            engine,
            online: false,
            connected: true,
            switched_off: false,
            gone: false,
            reach: Reach::Connecting,
            following: Task::ready(()),
        }
    }

    pub fn hear_reach(&mut self, cx: &mut Context<Self>) {
        let reach = self.engine.reach().unwrap_or(Reach::Off);
        // While it tries again by itself, the line stays as it is.
        let again = reach == Reach::Connecting && matches!(self.reach, Reach::Waiting(_));
        if !again {
            self.reach = reach;
        }
        cx.notify();
    }

    /// What its threads show is how they are now, and a prompt can go there.
    pub fn is_reached(&self) -> bool {
        !self.gone && self.reach == Reach::Connected
    }

    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        if !self.gone {
            self.reach = Reach::Connecting;
            self.engine.retry();
            cx.notify();
        }
    }

    /// `None` while everything of it is up to date. The words are those of the
    /// phone app.
    pub fn line(&self) -> Option<Line> {
        let name = &self.name;
        let line = |text: String, short, retry| Some(Line { text, short, retry });
        if self.gone {
            let text = format!("{name} is no longer one of your devices.");
            return line(text, "removed", false);
        }
        match &self.reach {
            Reach::Connected => None,
            Reach::Connecting => line(format!("Connecting to {name}…"), "connecting…", false),
            Reach::Off | Reach::Waiting(_) if self.switched_off => line(
                "Globe Connect is off. Turn it on in Settings → Phones and computers.".into(),
                "Globe Connect is off",
                false,
            ),
            Reach::Off | Reach::Waiting(_) if !self.connected => line(
                "This computer isn’t connected to Globe Connect. Trying again.".into(),
                "not connected",
                true,
            ),
            Reach::Off | Reach::Waiting(_) if !self.online => line(
                format!("Globe isn’t running on {name}. Trying again."),
                "Globe isn’t running",
                true,
            ),
            Reach::Off | Reach::Waiting(_) => line(
                format!("Can’t reach {name}. Trying again."),
                "can’t be reached",
                true,
            ),
            Reach::Refused(why) => {
                let text = match why {
                    Why::Update(_) => format!(
                        "{name} runs another version of Globe. Update Globe there and on this computer."
                    ),
                    Why::Said(error) => error.message.clone(),
                    Why::Removed | Why::WrongComputer | Why::PairingLost => {
                        format!("{name} doesn’t let this computer in.")
                    }
                };
                line(text, "not connected", true)
            }
        }
    }
}
