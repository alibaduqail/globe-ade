//! Choosing a revision leaves the previous comparison in place until the user picks one.
use super::{Phase, Review, Source};
use crate::press::Subject;
use globe_core::git::{self, HistoryEntry, Stop};
use gpui::{AppContext, Context, ScrollStrategy, SharedString, Window};

/// The stable identity shared by a picker row and comments on its lines.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) enum Historical {
    Turn(usize),
    Commit(SharedString),
}

impl Subject for Historical {}

impl Source {
    pub(super) fn historical(&self) -> Option<Historical> {
        match self {
            Self::Current | Self::Since(_) => None,
            Self::Turn(turn) => Some(Historical::Turn(turn.number)),
            Self::Commit(entry) => Some(Historical::Commit(entry.oid().to_owned().into())),
        }
    }
}

pub(super) enum Picker {
    Turns(usize),
    Loading(Stop),
    Failed(String),
    Commits {
        entries: Vec<HistoryEntry>,
        cursor: usize,
    },
}

impl Drop for Picker {
    fn drop(&mut self) {
        if let Self::Loading(stop) = self {
            stop.now();
        }
    }
}

impl Review {
    pub(super) fn choose_commits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.phase {
            Phase::Ready | Phase::Choosing(Picker::Turns(_)) => {}
            Phase::Choosing(_) => {
                self.escape(window, cx);
                return;
            }
            _ => return,
        }
        self.keep_comment(cx);
        self.focus.focus(window, cx);
        let stop = Stop::default();
        self.set_phase(Phase::Choosing(Picker::Loading(stop.clone())), cx);
        let place = self.place.clone();
        cx.spawn(async move |this, cx| {
            if stop.stopped() {
                return;
            }
            let job = stop.clone();
            let result = cx
                .background_spawn(async move { git::recent_commits(&place, &job) })
                .await;
            let _ = this.update(cx, |review, cx| {
                // A preview behind the picker can advance the file revision. Only
                // this request's token survives until its picker is replaced.
                if stop.stopped() {
                    return;
                }
                let picker = match result {
                    Err(why) => Picker::Failed(why),
                    Ok(entries) => {
                        let cursor = match &review.source {
                            Source::Commit(current) => entries
                                .iter()
                                .position(|entry| entry.oid() == current.oid())
                                .unwrap_or(0),
                            _ => 0,
                        };
                        if !entries.is_empty() {
                            review
                                .picker_scroll
                                .scroll_to_item(cursor, ScrollStrategy::Nearest);
                        }
                        Picker::Commits { entries, cursor }
                    }
                };
                review.set_phase(Phase::Choosing(picker), cx);
            });
        })
        .detach();
    }

    pub(super) fn pick(&self, index: usize) -> Option<Source> {
        match &self.phase {
            Phase::Choosing(Picker::Turns(_)) => {
                self.turns.get(index).cloned().map(Source::from_turn)
            }
            Phase::Choosing(Picker::Commits { entries, .. }) => {
                entries.get(index).cloned().map(Source::Commit)
            }
            _ => None,
        }
    }
}
