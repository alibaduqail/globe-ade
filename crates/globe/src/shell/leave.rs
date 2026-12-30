//! Asks before Globe quits or a space goes while agents are at work there. The
//! agents of a host can also go on without the window.
use super::{Shell, Space, host::Says};
use crate::ui::{self, button};
use gpui::{prelude::*, *};
use gpui_component::FocusTrapElement as _;
use std::time::{Duration, Instant};

/// A second click on what opened the question must not answer it.
const SETTLE: Duration = Duration::from_millis(500);
/// As many threads as the question names.
const NAMED: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Leave {
    Quit,
    Remove(EntityId),
}

pub(super) struct Question {
    leave: Leave,
    asked: Instant,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
}

/// What would stop, in the order of the sidebar.
#[derive(Default)]
struct Work {
    working: usize,
    waiting: usize,
    /// These go on by themselves at some time.
    later: usize,
    /// What is new in these is on no disk.
    unsaved: usize,
    names: Vec<String>,
}

impl Work {
    fn of<'a>(spaces: impl Iterator<Item = &'a Space>, cx: &App) -> Self {
        let mut work = Self::default();
        for space in spaces {
            for thread in &space.threads {
                thread.read(cx).with_summary(|chat| {
                    work.unsaved += usize::from(chat.unsaved);
                    if chat.at_work && chat.needs_attention {
                        work.waiting += 1;
                    } else if chat.at_work {
                        work.working += 1;
                    } else if chat.goes_on_ms.is_some() {
                        work.later += 1;
                    } else if !chat.unsaved {
                        return;
                    }
                    let name = space.project.name();
                    work.names.push(format!("{name}  ·  {}", chat.title));
                });
            }
        }
        work
    }

    /// Whether there is something to ask about.
    fn any(&self) -> bool {
        !self.names.is_empty()
    }

    /// The threads that would stop.
    fn count(&self) -> usize {
        self.working + self.waiting + self.later
    }

    fn lost(&self) -> Option<String> {
        match self.unsaved {
            0 => None,
            1 => Some("1 thread couldn’t be saved, and what is new in it would be lost.".into()),
            n => Some(format!(
                "{n} threads couldn’t be saved, and what is new in them would be lost."
            )),
        }
    }

    /// Such as "2 agents are still working and 1 is waiting for your answer."
    fn sentence(&self) -> String {
        let agents = |count| if count == 1 { "agent is" } else { "agents are" };
        let later = match self.later {
            0 => String::new(),
            1 => "1 thread continues by itself later.".into(),
            n => format!("{n} threads continue by themselves later."),
        };
        let now = match (self.working, self.waiting) {
            (0, 0) if self.later > 0 => return later,
            // Such a thread may have been saved while the question is open.
            (0, 0) if self.unsaved > 0 => return String::new(),
            (0, 0) => "The agents have finished.".into(),
            (n, 0) => format!("{n} {} still working.", agents(n)),
            (0, n) => format!("{n} {} waiting for your answer.", agents(n)),
            (n, m) => format!(
                "{n} {} still working and {m} {} waiting for your answer.",
                agents(n),
                if m == 1 { "is" } else { "are" }
            ),
        };
        format!("{now} {later}").trim_end().into()
    }
}

/// Quits, unless a window has something to ask first.
pub(super) fn quit(cx: &mut App) {
    quit_unless(cx, Shell::asks_to_quit);
}

/// Quits, and ends the agents of the host too.
pub(super) fn stop_and_quit(cx: &mut App) {
    quit_unless(cx, |shell, _, _| {
        shell.host.keep = false;
        false
    });
}

/// Closes every window because the system asked this process to end. What the
/// agents do goes on, unless their process is asked too.
pub(crate) fn close_all(cx: &mut App) {
    quit_unless(cx, |shell, _, _| {
        shell.host.keep = true;
        false
    });
}

fn quit_unless(
    cx: &mut App,
    asks: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) -> bool + 'static,
) {
    // The window that a key came from is in use until this returns.
    cx.defer(move |cx| {
        for window in cx.windows() {
            let asks = window.update(cx, |root, window, cx| {
                let view = match root.downcast::<gpui_component::Root>() {
                    Ok(root) => root.read(cx).view().clone(),
                    Err(view) => view,
                };
                let shell = view.downcast::<Shell>().ok();
                shell.is_some_and(|shell| {
                    shell.update(cx, |s, cx| {
                        s.any_editor_stays_open(window, cx)
                            || s.profile_stays_open(window, cx)
                            || asks(s, window, cx)
                    })
                })
            });
            if asks.unwrap_or(false) {
                return;
            }
        }
        cx.quit();
    });
}

/// Closes a window as its close button does.
pub(super) fn close(window: &mut Window) {
    window.on_next_frame(|window, cx| {
        let root = window.root::<gpui_component::Root>().flatten();
        let shell = root
            .and_then(|root| root.read(cx).view().clone().downcast::<Shell>().ok())
            .or_else(|| window.root::<Shell>().flatten());
        let stays = |shell: Entity<Shell>| shell.update(cx, |s, cx| s.stays_open(window, cx));
        if !shell.is_some_and(stays) {
            cx.quit();
        }
    });
    window.refresh();
}

impl Shell {
    fn any_editor_stays_open(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.editor_stays_open(window, cx)
            || self.popout_editor_stays_open(cx)
            || self
                .server_view()
                .is_some_and(|server| server.update(cx, |s, cx| s.ask_file_close(window, cx)))
    }

    fn profile_stays_open(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Flush the last keystroke before the decision, while Cancel is still possible.
        if self.board_save.is_some() {
            self.save();
        }
        self.saver.finish();
        if !self.saver.unconfirmed() {
            return false;
        }
        self.ask(Leave::Quit, window, cx);
        window.activate_window();
        true
    }

    /// Agents on a separate host keep running when just the window closes.
    pub(super) fn stays_open(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.any_editor_stays_open(window, cx)
            || self.profile_stays_open(window, cx)
            || (!self.host.apart() || self.engine.holds_unsaved()) && self.asks_to_quit(window, cx)
        {
            return true;
        }
        self.host.keep = true;
        false
    }

    /// Whether quitting now would end something, or leave it running unseen.
    fn has_work(&self, cx: &App) -> bool {
        Work::of(self.spaces.iter(), cx).any()
            || self.host.apart()
                && (self.engine.working() > 0
                    || self.phone.read(cx).is_on()
                    || self.connect.read(cx).is_on().unwrap_or_else(|| self.engine.caught_up())
                    || self.engine.holds_unsaved()
                    // It isn't linked while it still finishes its turns, so they
                    // aren't counted.
                    || self.host.says == Says::Updating
                    || self.may_be_working())
    }

    /// Agents were at work as this window opened, and it can't show them yet.
    fn may_be_working(&self) -> bool {
        self.host.working > 0 && !self.engine.caught_up()
    }

    /// Whether Globe has to stay open until the user has answered.
    pub(super) fn asks_to_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_work(cx) {
            // Without a link nobody here knows what the agents do. Their process
            // does, and ends by itself if that is nothing.
            self.host.keep = !self.engine.caught_up();
            return false;
        }
        self.ask(Leave::Quit, window, cx);
        // It may be behind other windows, or in the Dock.
        window.activate_window();
        true
    }

    /// Removes a space. If agents are at work there, asks first.
    pub(super) fn remove_or_ask(
        &mut self,
        space: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.find(space) else {
            return;
        };
        if Work::of(self.spaces[index..=index].iter(), cx).any() {
            self.ask(Leave::Remove(space), window, cx);
        } else if !self.just_took(cx) {
            self.remove(space, window, cx);
        }
    }

    fn ask(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        let previous = match self.question.take() {
            Some(question) => question.previous,
            None => window.focused(cx),
        };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.question = Some(Question {
            leave,
            asked: cx.background_executor().now(),
            focus,
            previous,
        });
        cx.notify();
    }

    fn stay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.question.take() else {
            return;
        };
        match question.previous {
            Some(focus) => focus.focus(window, cx),
            None => self.focus_page(window, cx),
        }
        cx.notify();
    }

    fn go(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(question) = self.question.take_if(|q| now - q.asked >= SETTLE) else {
            return;
        };
        match question.leave {
            Leave::Quit => {
                // A disk change can arrive while the question about agents is open.
                if !self.any_editor_stays_open(window, cx) {
                    self.host.keep = keep;
                    cx.quit();
                }
            }
            Leave::Remove(space) => self.remove(space, window, cx),
        }
        cx.notify();
    }

    pub(super) fn question_view(&self, cx: &mut Context<Self>) -> Option<Deferred> {
        let question = self.question.as_ref()?;
        let goes_on = question.leave == Leave::Quit && self.host.apart();
        let (title, does, spaces, consequence, answer) = match question.leave {
            Leave::Quit if goes_on => {
                let working = self.engine.working() > 0
                    || self.host.says == Says::Updating
                    || self.may_be_working();
                let (title, detail) = super::host::question(
                    working,
                    self.phone.read(cx).is_on(),
                    self.connect.read(cx).is_on(),
                )
                .unwrap_or((
                    "Quit Globe?",
                    "You can close only the window to keep the host running.",
                ));
                (
                    title.to_owned(),
                    "Quitting stops",
                    &self.spaces[..],
                    detail,
                    "Stop everything and quit",
                )
            }
            Leave::Quit => (
                "Quit Globe?".to_owned(),
                "Quitting stops",
                &self.spaces[..],
                "Globe keeps your threads and what the agents wrote so far.",
                "Quit",
            ),
            Leave::Remove(space) => {
                let index = self.find(space)?;
                (
                    format!("Remove {}?", self.spaces[index].project.name()),
                    "Removing the project stops",
                    &self.spaces[index..=index],
                    "Your files and threads stay. Add the folder again to get the threads back.",
                    "Remove",
                )
            }
        };
        let work = Work::of(spaces.iter(), cx);
        let mut happens = match self.host.says {
            Says::Updating if goes_on => {
                "Agents that started before the update may still be working.".to_owned()
            }
            _ if goes_on && !work.any() => match self.may_be_working() {
                true => "Agents worked while Globe was closed, and may still be.".to_owned(),
                false => String::new(),
            },
            _ => work.sentence(),
        };
        if work.count() > 0 {
            let them = if work.count() == 1 { "it" } else { "them" };
            happens = format!("{happens} {does} {them}.");
        }
        if let Some(lost) = work.lost() {
            happens = format!("{happens} {lost}").trim_start().into();
        }
        if goes_on && self.phone.read(cx).is_on() {
            let and = if happens.is_empty() { "" } else { " " };
            happens = format!("{happens}{and}Phone access is on, and stopping ends it.");
        }
        if goes_on && self.engine.holds_unsaved() {
            let and = if happens.is_empty() { "" } else { " " };
            happens = format!(
                "{happens}{and}The text you just typed isn’t saved yet, and is lost if Globe \
                 closes now."
            );
        }
        if question.leave == Leave::Quit && self.saver.unconfirmed() {
            happens = format!(
                "{happens} Closing now may lose unsaved project settings or board drafts. \
                 Cancel to retry saving or reconnect to the host."
            )
            .trim_start()
            .into();
        }
        let more = work.names.len().saturating_sub(NAMED);
        let names = work.names.into_iter().take(NAMED);
        let names = names.chain((more > 0).then(|| format!("and {more} more")));
        let card =
            div()
                .id("question")
                .debug_selector(|| "question".into())
                .role(Role::AlertDialog)
                .aria_label(title.clone())
                .track_focus(&question.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.stay(window, cx);
                    }
                    cx.stop_propagation();
                }))
                // Three answers in one row need more room than two.
                .w(px(if goes_on { 520. } else { 420. }))
                .max_w(relative(0.92))
                .p(px(22.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .rounded(px(14.))
                .border_1()
                .border_color(ui::BORDER)
                .bg(ui::RAISED)
                .shadow_lg()
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(ui::TEXT)
                .child(
                    div()
                        .text_size(px(17.))
                        .line_height(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::STRONG)
                        .child(title),
                )
                .child(happens)
                .child(
                    div().flex().flex_col().gap(px(2.)).children(
                        names.map(|name| div().truncate().text_color(ui::MUTED).child(name)),
                    ),
                )
                .child(consequence)
                .child(
                    div()
                        .mt(px(4.))
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("question-stay", "Cancel")
                                .acts_on(crate::press::Fixed)
                                .on_click(cx.listener(|this, _, window, cx| this.stay(window, cx))),
                        )
                        .when(goes_on, |row| {
                            let keep = button("question-keep", "Close window, keep working");
                            row.child(keep.acts_on(crate::press::Fixed).on_click(
                                cx.listener(|this, _, window, cx| this.go(true, window, cx)),
                            ))
                        })
                        .child(
                            button("question-go", answer)
                                .danger()
                                .acts_on(answer)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.go(false, window, cx)),
                                ),
                        ),
                )
                .focus_trap("question-keys", &question.focus);
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(black().opacity(0.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(card),
            )
            .with_priority(3),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Work;

    #[test]
    fn what_would_be_lost_is_said_beside_what_would_stop() {
        let work = |working, unsaved| Work {
            working,
            unsaved,
            ..Default::default()
        };
        // A thread at work that couldn't be saved is one that stops, and not two.
        let both = work(1, 1);
        assert_eq!(both.count(), 1);
        assert_eq!(both.sentence(), "1 agent is still working.");
        assert!(
            both.lost()
                .is_some_and(|lost| lost.starts_with("1 thread couldn’t be saved"))
        );
        let only = work(0, 2);
        assert_eq!((only.count(), only.sentence()), (0, String::new()));
        assert!(only.lost().is_some());
        assert!(work(1, 0).lost().is_none());
    }
}
