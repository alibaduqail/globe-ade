use super::ConnectedTranscript;
use crate::diff_find::{Event, Finder, Index};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
use std::{sync::atomic::Ordering, time::Duration};

impl ConnectedTranscript {
    pub(crate) fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(finder) = &self.finder {
            finder.update(cx, |finder, cx| finder.focus(window, cx));
            return;
        }
        let previous = window.focused(cx);
        let finder = Finder::new("Find in conversation", window, cx);
        cx.subscribe_in(&finder, window, move |view, source, event, window, cx| {
            if view.finder.as_ref() != Some(source) {
                return;
            }
            match event {
                Event::Close => {
                    view.finder = None;
                    view.reindex = None;
                    if let Some(focus) = &previous {
                        focus.focus(window, cx);
                    }
                    cx.emit(());
                }
                Event::Changed(Some(hit)) => {
                    if let Some(block) = view.blocks.get(hit.file)
                        && hit.row < block.body.len()
                        && visible(&block.body.part(hit.row)).as_ref() == hit.text.as_ref()
                    {
                        view.list.scroll_to_reveal_item(block.first + hit.row);
                    }
                }
                Event::Changed(None) => {}
            }
            cx.notify();
        })
        .detach();
        self.finder = Some(finder);
        cx.emit(());
        cx.defer_in(window, |view, _, cx| view.index_messages(cx));
        cx.notify();
    }

    pub(super) fn reindex_soon(&mut self, cx: &mut Context<Self>) {
        if self.finder.is_none() || self.reindex.is_some() {
            return;
        }
        self.reindex = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = view.update(cx, |view, cx| view.index_messages(cx));
        }));
    }

    fn index_messages(&mut self, cx: &mut Context<Self>) {
        self.reindex = None;
        let Some(finder) = &self.finder else { return };
        let rows: Vec<_> = self
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(i, block)| {
                (0..block.body.len()).map(move |part| (i, part, block.body.part(part)))
            })
            .collect();
        finder.update(cx, |finder, cx| {
            finder.load(
                move |stop| {
                    let mut index = Index::default();
                    for (block, part, text) in rows {
                        if stop.load(Ordering::Relaxed) || !index.push(block, part, &visible(&text))
                        {
                            break;
                        }
                    }
                    index
                },
                cx,
            )
        });
    }
}
