//! What the user has to say about lines of a change. All of it goes into one message.
use super::{
    Body, Commented, Patch, Quote, Reveal, Review, Snapshot, Source,
    history::Historical,
    name,
    patch::{self, Line},
};
use crate::{
    files::count,
    press::{Fixed, Serial, Subject},
    ui::{self, button},
};
use globe_core::git::{Area, Change};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use std::{
    hash::{Hash, Hasher},
    path::PathBuf,
};

/// A line as the user saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Spot {
    path: PathBuf,
    /// Saved comparisons can contain the same path, line and text.
    target: Option<Historical>,
    /// A file that is staged and was changed again is in the list twice.
    area: Area,
    number: u32,
    /// The number is from before the change, because the line is gone.
    before: bool,
    text: SharedString,
}

impl Hash for Spot {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self {
            path,
            target,
            area,
            number,
            before,
            text,
        } = self;
        (path, target, area, number, before, &**text).hash(state);
    }
}

impl Subject for Spot {}

impl Spot {
    pub fn of(file: &Change, line: &Line, target: Option<Historical>) -> Option<Self> {
        let (number, before) = match (line.new, line.old) {
            (Some(new), _) => (new, false),
            (None, old) => (old?, true),
        };
        let path = match &file.from {
            Some(from) if before => from,
            _ => &file.path,
        };
        Some(Self {
            path: path.clone(),
            target,
            area: file.area,
            number,
            before,
            text: line.text.clone(),
        })
    }

    fn is_in(&self, file: &Change) -> bool {
        self.path == file.path || file.from.as_ref() == Some(&self.path)
    }

    /// The line with its file and number, for a message to the agent.
    fn quote(&self, gone: bool) -> String {
        let text = self.text.trim_end();
        let end = text.floor_char_boundary(300);
        let more = if end < text.len() { "…" } else { "" };
        let when = match (gone, self.before) {
            (true, _) => " (this line has changed since)",
            (false, true) => " (before the change)",
            (false, false) => "",
        };
        let source = match &self.target {
            Some(Historical::Turn(n)) => format!(" (turn {n})"),
            Some(Historical::Commit(oid)) => format!(" (commit {})", &oid[..8]),
            None => String::new(),
        };
        let place = format!("{}:{}{source}{when}\n", name(&self.path), self.number);
        match text {
            "" => place,
            _ => format!("{place}> {}{more}\n", &text[..end]),
        }
    }
}

struct Comment {
    id: usize,
    spot: Spot,
    /// No line of the file is like this any more.
    gone: bool,
    /// Only a part of the file is on screen, without this line.
    away: bool,
    words: String,
}

/// The field that is open below a line.
struct Writing {
    spot: Spot,
    gone: bool,
    away: bool,
    /// The comment that these words are for, if it is an old one.
    id: Option<usize>,
    field: Entity<TextareaState>,
}

#[derive(Default)]
pub(super) struct Comments {
    list: Vec<Comment>,
    next: usize,
    writing: Option<Writing>,
}

impl Comments {
    /// All of them, in the order in which they were written, as they go to the agent.
    pub(super) fn said(&self, cx: &App) -> Vec<String> {
        let writing = self.writing.as_ref();
        let field = |open: &Writing| open.field.read(cx).value().to_string();
        let now = |comment: &Comment| {
            let open = writing.filter(|writing| writing.id == Some(comment.id));
            open.map_or_else(|| comment.words.clone(), field)
        };
        let list = self.list.iter().map(|c| (&c.spot, c.gone, now(c)));
        let new = writing.filter(|writing| writing.id.is_none());
        let all = list.chain(new.map(|open| (&open.spot, open.gone, field(open))));
        let all = all.filter(|(.., words)| !words.trim().is_empty());
        all.map(|(spot, gone, words)| format!("{}{}", spot.quote(gone), words.trim()))
            .collect()
    }

    /// Each comment goes with its line, which another edit can have moved. `files` are
    /// all that changed, and `lines` those of `file`, which is on screen.
    fn settle(
        &mut self,
        files: &[Change],
        file: &Change,
        lines: &[Spot],
        target: Option<Historical>,
    ) {
        let writing = self.writing.as_mut();
        let writing = writing.map(|open| (&mut open.spot, &mut open.gone, &mut open.away));
        let list = self.list.iter_mut();
        let list = list.map(|c| (&mut c.spot, &mut c.gone, &mut c.away));
        for (spot, gone, away) in list.chain(writing) {
            if spot.target != target {
                continue;
            }
            let own = |file: &Change| spot.is_in(file) && file.area == spot.area;
            // The other half of the file has it, if there is one.
            if !spot.is_in(file) || !own(file) && files.iter().any(own) {
                continue;
            }
            let same = |line: &&Spot| line.before == spot.before && line.text == spot.text;
            let mut same = lines.iter().filter(same);
            // The other view shows the same file, so a line has the same number there. Any
            // other line with these words is another one. What was there before is counted
            // from another moment in each view.
            let other_view = (file.area == Area::Since) != (spot.area == Area::Since);
            let near = match other_view {
                true => same.find(|line| line.number == spot.number && !line.before),
                false => same.min_by_key(|line| line.number.abs_diff(spot.number)),
            };
            // Both can leave out a line that is as it was.
            *away = near.is_none() && (other_view || file.area == Area::Since);
            if *away {
                continue;
            }
            *gone = near.is_none();
            match near {
                Some(near) => *spot = near.clone(),
                None => spot.area = file.area,
            }
        }
    }

    /// The one that is open.
    pub fn field(&self) -> Option<&Entity<TextareaState>> {
        self.writing.as_ref().map(|writing| &writing.field)
    }

    /// Whether the open one is on screen while this file is. One on a file that isn't in
    /// the list is in the bar, so it always is.
    pub fn in_view<'a>(
        &self,
        file: Option<&Change>,
        files: impl IntoIterator<Item = &'a Change>,
        target: Option<Historical>,
    ) -> bool {
        self.writing.as_ref().is_some_and(|open| {
            let shown = file.is_some_and(|file| open.spot.is_in(file));
            open.spot.target != target
                || shown
                || !files.into_iter().any(|file| open.spot.is_in(file))
        })
    }

    pub fn writes(&self, window: &Window, cx: &App) -> bool {
        let writing = self.writing.as_ref();
        writing.is_some_and(|open| open.field.focus_handle(cx).is_focused(window))
    }
}

/// "1 comment" or "2 comments".
pub(crate) fn comments(number: usize) -> String {
    match number {
        1 => "1 comment".into(),
        n => format!("{} comments", count(n)),
    }
}

impl Review {
    pub(super) fn editing_row(
        &self,
        snapshot: &Snapshot,
        patch: &Patch,
        window: &Window,
        cx: &App,
    ) -> Option<usize> {
        let open = self.comments.writing.as_ref()?;
        let spot = &open.spot;
        if !open.field.focus_handle(cx).is_focused(window)
            || spot.target != self.source.historical()
            || !spot.is_in(snapshot.file()?)
        {
            return None;
        }
        if open.gone || open.away {
            return Some(0);
        }
        patch.rows.iter().position(|row| {
            let patch::Row::Line(line) = row else {
                return false;
            };
            let number = if spot.before { line.old } else { line.new };
            number == Some(spot.number) && line.text == spot.text
        })
    }

    /// Opens a field below the line, with what was said about it before.
    pub(super) fn comment_on(&mut self, spot: &Spot, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.finder = None;
        self.keep_comment(cx);
        let old = self.comments.list.iter().find(|old| old.spot == *spot);
        let id = old.map(|old| old.id);
        let gone = old.is_some_and(|old| old.gone);
        let away = old.is_some_and(|old| old.away);
        let words = old.map(|old| old.words.clone()).unwrap_or_default();
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("What should the agent know about this line?")
                .default_value(words.clone())
        });
        let end = words.len();
        field.update(cx, |field, cx| field.set_selected_range(end..end, cx));
        cx.subscribe_in(
            &field,
            window,
            |this, _, event: &InputEvent, w, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    this.end_comment(w, cx);
                }
                InputEvent::Change => this.commented(cx),
                _ => {}
            },
        )
        .detach();
        field.focus_handle(cx).focus(window, cx);
        self.comments.writing = Some(Writing {
            spot: spot.clone(),
            gone,
            away,
            id,
            field,
        });
        cx.notify();
    }

    /// Closes the field. Its words stay, and a comment without any is none.
    pub(super) fn keep_comment(&mut self, cx: &mut Context<Self>) {
        let Some(Writing {
            spot,
            gone,
            away,
            id,
            field,
        }) = self.comments.writing.take()
        else {
            return;
        };
        let words = field.read(cx).value().trim().to_owned();
        let list = &mut self.comments.list;
        match list.iter_mut().find(|old| Some(old.id) == id) {
            Some(old) if !words.is_empty() => old.words = words,
            Some(_) => list.retain(|old| Some(old.id) != id),
            None if words.is_empty() => {}
            None => {
                self.comments.next += 1;
                let id = self.comments.next;
                list.push(Comment {
                    id,
                    spot,
                    gone,
                    away,
                    words,
                });
            }
        }
        self.commented(cx);
    }

    /// Tells the chat, which outlives this page.
    fn commented(&self, cx: &mut Context<Self>) {
        let said = self.comments.said(cx);
        cx.emit(Commented {
            count: said.len(),
            text: said.join("\n\n"),
        });
        cx.notify();
    }

    /// The same, and the keys are for the list again. Returns whether a field was open.
    pub(super) fn end_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let open = self.comments.writing.is_some();
        self.keep_comment(cx);
        if open {
            self.focus.focus(window, cx);
        }
        open
    }

    fn remove_comment(&mut self, id: usize, cx: &mut Context<Self>) {
        self.comments.list.retain(|comment| comment.id != id);
        self.commented(cx);
    }

    /// Puts all of them into the message.
    pub(super) fn send_comments(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.finder = None;
        self.keep_comment(cx);
        let said = self.comments.said(cx).join("\n\n");
        self.comments.list.clear();
        self.commented(cx);
        if !said.is_empty() {
            cx.emit(Quote(said));
        }
    }

    /// Finds the lines of the comments again, after the text on screen was read.
    pub(super) fn settle_comments(&mut self) {
        if self.comments.list.is_empty() && self.comments.writing.is_none() {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let (Some(file), Body::Patch(patch)) = (snapshot.file(), &snapshot.body) else {
            return;
        };
        let target = self.source.historical();
        let lines = patch.rows.iter().filter_map(|row| match row {
            patch::Row::Line(line) => Spot::of(file, line, target.clone()),
            _ => None,
        });
        let lines: Vec<_> = lines.collect();
        self.comments
            .settle(snapshot.changes.files(), file, &lines, target);
    }

    /// The cards of these comments, and the field in place of the one that is open.
    fn cards(
        &self,
        here: impl Fn(&Spot, bool, bool) -> bool,
        note: impl Fn(&Spot, bool) -> Option<String>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let writing = self.comments.writing.as_ref();
        let writing = writing.filter(|open| here(&open.spot, open.gone, open.away));
        let edited = writing.and_then(|open| open.id);
        let list = self.comments.list.iter();
        let list = list.filter(|c| Some(c.id) != edited && here(&c.spot, c.gone, c.away));
        let cards = list.map(|c| self.comment_card(c, note(&c.spot, c.away), cx));
        let field = writing.map(|open| self.comment_field(open, note(&open.spot, open.away), cx));
        cards.chain(field).collect()
    }

    /// What was said about this line, and the field if it is open here.
    pub(super) fn comments_at(&self, spot: &Spot, cx: &Context<Self>) -> Vec<AnyElement> {
        self.cards(
            |other, gone, away| !gone && !away && other == spot,
            |_, _| None,
            cx,
        )
    }

    /// Comments on this file whose line isn't there any more, or not in the part that is on
    /// screen. They are above its text.
    pub(super) fn comments_left_over(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let file = self.snapshot.as_ref().and_then(|snapshot| snapshot.file());
        let Some(file) = file else {
            return Vec::new();
        };
        let target = self.source.historical();
        let here = |spot: &Spot, gone: bool, away: bool| {
            spot.target == target && spot.is_in(file) && (away || gone && spot.area == file.area)
        };
        let note = |spot: &Spot, away: bool| {
            let (number, text) = (spot.number, spot.text.trim());
            Some(match away {
                true => format!("Line {number}: {text}"),
                false => format!("Line {number} has changed since: {text}"),
            })
        };
        self.cards(here, note, cx)
    }

    /// Comments on files that aren't in the list any more. The bar below has them.
    fn comments_elsewhere(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let files = snapshot.changes.files();
        let target = self.source.historical();
        let here = |spot: &Spot, _: bool, _: bool| {
            spot.target != target || !files.iter().any(|file| spot.is_in(file))
        };
        let note = |spot: &Spot, _: bool| {
            let (file, text) = (name(&spot.path), spot.text.trim());
            Some(match &spot.target {
                Some(Historical::Turn(n)) => format!("Turn {n} · {file}: {text}"),
                Some(Historical::Commit(oid)) => format!("Commit {} · {file}: {text}", &oid[..8]),
                None if matches!(self.source, Source::Current) => {
                    format!("{file} isn’t changed any more: {text}")
                }
                None => format!("{file}: {text}"),
            })
        };
        self.cards(here, note, cx)
    }

    fn comment_card(
        &self,
        comment: &Comment,
        note: Option<String>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (id, spot) = (comment.id, comment.spot.clone());
        below()
            .debug_selector(move || format!("git-comment-{id}"))
            .children(note.map(noted))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(8.))
                    // Its first line is level with the buttons.
                    .child(
                        div()
                            .flex_1()
                            .min_w(ui::pt(55.))
                            .py(ui::pt(3.))
                            .child(comment.words.clone()),
                    )
                    .child(
                        button(("git-comment-edit", id), "Edit")
                            .small()
                            .quiet()
                            .acts_on(spot)
                            .on_click(cx.listener(|this, spot: &Spot, w, cx| {
                                this.comment_on(spot, w, cx);
                            })),
                    )
                    .child(
                        button(("git-comment-remove", id), "Remove")
                            .small()
                            .quiet()
                            .acts_on(Serial(id))
                            .on_click(cx.listener(|this, &Serial(id), _, cx| {
                                this.remove_comment(id, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn comment_field(
        &self,
        writing: &Writing,
        note: Option<String>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let empty = writing.field.read(cx).value().trim().is_empty();
        below()
            .children(note.map(noted))
            .child(
                div()
                    .debug_selector(|| "git-comment-field".into())
                    .relative()
                    .rounded(px(6.))
                    .bg(ui::SUNKEN)
                    .child(
                        Textarea::new(&writing.field)
                            .appearance(false)
                            .bordered(false)
                            .aria_label(format!("Comment on line {}", writing.spot.number))
                            .w_full()
                            .text_size(ui::pt(13.)),
                    )
                    .when(self.reveal_in_line == Some(Reveal::Comment), |field| {
                        let input = writing.field.clone();
                        field.child(
                            canvas(
                                cx.processor(move |this, bounds, window, cx| {
                                    let caret = input.read(cx).prepaint_caret_geometry();
                                    window.request_autoscroll(
                                        caret.map_or(bounds, |c| c.cursor_bounds()),
                                    );
                                    this.reveal_in_line = None;
                                }),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                    }),
            )
            .child(
                div().flex().justify_end().gap(px(8.)).child(
                    button("git-comment-done", if empty { "Close" } else { "Done" })
                        .small()
                        .tip("Keeps the comment here  Enter")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.end_comment(w, cx);
                        })),
                ),
            )
            .into_any_element()
    }

    /// How many there are, and the way to the message.
    pub(super) fn comments_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let all = self.comments.said(cx).len();
        let elsewhere = self.comments_elsewhere(cx);
        if all == 0 && elsewhere.is_empty() {
            return None;
        }
        let title = match all {
            0 | 1 => "Add it to the message".to_owned(),
            2 => "Add both to the message".to_owned(),
            all => format!("Add all {all} to the message"),
        };
        let bar = div()
            .debug_selector(|| "git-comments".into())
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(ui::MUTED)
                    .child(format!("{} for the agent", comments(all))),
            )
            .child(
                button("git-comments-add", title)
                    .small()
                    .tip("Goes back to the chat, where you can write more before you send it")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, _, cx| this.send_comments(cx))),
            );
        Some(div().flex().flex_col().children(elsewhere).child(bar))
    }
}

fn noted(note: String) -> Div {
    div().text_color(ui::MUTED).child(note)
}

/// The room below a line, in line with its text.
fn below() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .mx(px(13.))
        .my(px(4.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(ui::RAISED)
        .border_1()
        .border_color(ui::BORDER)
        .font_family(".SystemUIFont")
        .text_size(ui::pt(13.))
        .line_height(ui::pt(19.))
        .text_color(ui::TEXT)
}
