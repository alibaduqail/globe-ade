//! The file list fixes both the scope and the order of a search.
use super::{Body, Patch, Phase, Reveal, Review, matches};
use crate::diff_find::{Event, Finder, Index};
use globe_core::git::{self, Change, Preview, Workspace};
use gpui::{App, Context, ListOffset, Window};
use std::sync::atomic::{AtomicBool, Ordering};

const FILES: usize = 200;
const BYTES: usize = 16 * 1024 * 1024;

enum File {
    Displayed(Patch),
    Read(Change),
}

impl Review {
    pub fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(finder) = &self.finder {
            finder.update(cx, |finder, cx| finder.focus(window, cx));
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if !matches!(self.phase, Phase::Ready) || snapshot.index.is_none() {
            return;
        }
        let mut index = Index::default();
        let mut listed: Vec<_> = self.listed().take(FILES + 1).collect();
        if listed.len() > FILES {
            index.partial();
            listed.truncate(FILES);
            // Keep the selected patch even when it falls beyond the limit.
            if let Some(selected) = snapshot.index
                && let Some(last) = listed.last_mut()
                && selected > *last
                && matches(&snapshot.changes.files()[selected], &self.words(cx))
            {
                *last = selected;
            }
        }
        let mut remaining = BYTES;
        let mut files = Vec::with_capacity(listed.len());
        for i in listed {
            let file = match &snapshot.body {
                Body::Patch(patch) if snapshot.index == Some(i) => {
                    remaining -= patch.bytes;
                    File::Displayed(patch.clone())
                }
                Body::Failed(_) | Body::Note(_) if snapshot.index == Some(i) => {
                    index.partial();
                    continue;
                }
                _ => File::Read(snapshot.changes.files()[i].clone()),
            };
            files.push((i, file));
        }
        let place = self.place.clone();
        let finder = Finder::open(window, cx, move |stop| {
            load(&place, files, index, remaining, stop)
        });
        cx.subscribe_in(
            &finder,
            window,
            |this, finder, event: &Event, window, cx| {
                if this.finder.as_ref() != Some(finder) {
                    return;
                }
                match event {
                    Event::Close => this.close_find(window, cx),
                    Event::Changed(hit) => {
                        if let Some(hit) = hit {
                            this.select(hit.file, cx);
                            this.reveal_match(cx);
                        }
                        cx.notify();
                    }
                }
            },
        )
        .detach();
        self.finder = Some(finder);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finder = None;
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    // The user can type or step again while select reads another file.
    pub(super) fn reveal_match(&mut self, cx: &App) {
        let (Some(finder), Some(snapshot)) = (&self.finder, &self.snapshot) else {
            return;
        };
        let marks = finder.read(cx).marks();
        if let Some(hit) = marks.current()
            && snapshot.index == Some(hit.file)
            && let Body::Patch(patch) = &snapshot.body
            && let Some(row) = patch.rows.get(hit.row)
            && *row.text() == hit.text
            && let Some(item_ix) = patch.split.display(self.layout, hit.row)
        {
            self.reveal_in_line = Some(Reveal::Word(hit.row));
            self.lines.scroll_to(ListOffset {
                item_ix,
                ..Default::default()
            });
        }
    }
}

fn load(
    place: &Workspace,
    files: Vec<(usize, File)>,
    mut index: Index,
    mut remaining: usize,
    stop: &AtomicBool,
) -> Index {
    for (file, input) in files {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let patch = match input {
            File::Displayed(patch) => patch,
            File::Read(change) => {
                // Git returns whole previews, so reserve one before reading.
                if remaining < git::DIFF_PREVIEW_BYTES {
                    index.partial();
                    continue;
                }
                let Ok(Preview {
                    change,
                    patch: Ok(text),
                }) = git::diff(place, &change)
                else {
                    index.partial();
                    continue;
                };
                remaining -= text.len();
                Patch::new(&change.path, &text)
            }
        };
        for (row, line) in patch.rows.iter().enumerate() {
            if stop.load(Ordering::Relaxed) || !index.push(file, row, line.text()) {
                return index;
            }
        }
    }
    index
}
