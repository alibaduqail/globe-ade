//! A Rio grid without a local process. Only keys, explicit paste and measured
//! geometry leave this view. The local terminal's link and wheel handlers stay out.
use super::{
    Origin, Screen, follow_size,
    rio::{Feed, Msg, Terminal},
    style,
};
use crate::ui;
use gpui::{prelude::*, *};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    Text(String),
    Resize { cols: u16, rows: u16 },
    Rejected,
}

pub(crate) struct Remote {
    terminal: Entity<Terminal>,
    feed: Feed,
    pub(super) can_add_to_chat: bool,
}

impl EventEmitter<Input> for Remote {}
impl EventEmitter<super::AddToChat> for Remote {}

impl Remote {
    #[cfg(test)]
    pub(crate) fn visible_text(&self) -> String {
        self.feed.text()
    }

    pub(crate) fn new(history: &str, cx: &mut Context<Self>) -> Self {
        let style = style(ui::CARD, cx);
        let (mut feed, source) = Feed::new(style.theme, 5_000);
        feed.remote_output(history);
        let terminal = Terminal::watch(source, style, cx);
        follow_size(cx, |view: &Self| [view.terminal.clone()]);
        cx.observe(&terminal, |view, _, cx| view.drain(cx)).detach();
        Self {
            terminal,
            feed,
            can_add_to_chat: true,
        }
    }

    pub(crate) fn with_chat(mut self, allowed: bool) -> Self {
        self.can_add_to_chat = allowed;
        self
    }

    pub(crate) fn output(&mut self, text: &str) {
        self.feed.remote_output(text);
    }

    pub(crate) fn clear(&mut self) {
        self.feed.remote_clear();
    }

    pub(super) fn drain(&mut self, cx: &mut Context<Self>) {
        while let Some(message) = self.feed.user_message() {
            let input = match message {
                Msg::Input(bytes) if bytes.is_empty() => continue,
                Msg::Input(bytes) => match String::from_utf8(bytes.into_owned()) {
                    Ok(data) if data.encode_utf16().take(65_537).count() <= 65_536 => {
                        Input::Text(data)
                    }
                    _ => Input::Rejected,
                },
                Msg::Resize(size) => Input::Resize {
                    cols: size.cols.clamp(1, 1000),
                    rows: size.rows.clamp(1, 500),
                },
                Msg::Shutdown => continue,
            };
            cx.emit(input);
        }
    }
}

impl Focusable for Remote {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.terminal.read(cx).focus_handle()
    }
}

impl Render for Remote {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "remote-terminal-grid".into())
            .size_full()
            .overflow_hidden()
            .child(Screen {
                terminal: self.terminal.clone(),
                origin: Origin::Remote(cx.weak_entity()),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Input, Remote};
    use gpui::{AppContext, ClipboardItem, Focusable, Modifiers, TestAppContext, px, size};
    use std::{cell::RefCell, rc::Rc};

    #[gpui::test]
    fn linux_clipboard_shortcuts_leave_plain_control_keys_for_the_shell(cx: &mut TestAppContext) {
        use gpui::{OperatingSystem, PlatformInfo, PlatformTarget};

        cx.set_platform_info(PlatformInfo {
            os: OperatingSystem::Linux,
            target: PlatformTarget::Native,
        });
        cx.update(crate::initialize);
        let (view, w) = cx.add_window_view(|window, cx| {
            let view = Remote::new("selected output\r\n\x1b[?2004h", cx);
            view.focus_handle(cx).focus(window, cx);
            view
        });
        w.simulate_resize(size(px(620.), px(280.)));
        w.run_until_parked();
        let mut sent = w.events::<Input, _>(&view);
        let mut input = || {
            std::iter::from_fn(|| sent.try_recv().ok())
                .filter(|event| !matches!(event, Input::Resize { .. }))
                .collect::<Vec<_>>()
        };
        w.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
        w.simulate_keystrokes("ctrl-shift-a ctrl-shift-c");
        assert_eq!(
            w.read_from_clipboard().unwrap().text().unwrap().trim(),
            "selected output"
        );
        assert!(input().is_empty());
        w.write_to_clipboard(ClipboardItem::new_string("one\ntwo".into()));
        w.simulate_keystrokes("ctrl-shift-v");
        assert_eq!(input(), [Input::Text("\x1b[200~one\rtwo\x1b[201~".into())]);
        w.simulate_keystrokes("ctrl-c ctrl-v");
        assert_eq!(
            input(),
            [Input::Text("\x03".into()), Input::Text("\x16".into())]
        );
    }

    #[gpui::test]
    fn find_visits_scrollback_without_sending_the_query_to_the_shell(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        let history = format!(
            "界 \x1b[31mError[1]\x1b[m\r\n{}ERROR[1]\r\n",
            "ok\r\n".repeat(100)
        );
        let (view, w) = cx.add_window_view(|window, cx| {
            let view = Remote::new(&history, cx);
            view.focus_handle(cx).focus(window, cx);
            view
        });
        let sent = Rc::new(RefCell::new(Vec::new()));
        let events = sent.clone();
        w.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &Input, _| {
                if let Input::Text(text) = event {
                    events.borrow_mut().push(text.clone());
                }
            })
            .detach();
        });
        w.simulate_resize(size(px(620.), px(280.)));
        let find = if cfg!(target_os = "macos") {
            "secondary-f"
        } else {
            "ctrl-shift-f"
        };
        let copy = if cfg!(target_os = "macos") {
            "secondary-c"
        } else {
            "ctrl-shift-c"
        };
        w.simulate_keystrokes(find);
        assert!(w.debug_bounds("terminal-find-input").is_some());
        w.simulate_input("error[1]");
        let copy_hit = |w: &mut gpui::VisualTestContext| {
            w.update(|window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
            w.simulate_keystrokes(copy);
            w.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap()
        };
        assert_eq!(copy_hit(w), "ERROR[1]");
        w.simulate_keystrokes(find);
        w.simulate_keystrokes("shift-enter");
        assert_eq!(copy_hit(w), "Error[1]");
        assert!(view.read_with(w, |v, cx| v.terminal.read(cx).scrolled_up()));
        w.simulate_keystrokes(find);
        w.simulate_keystrokes("enter escape");
        assert!(w.debug_bounds("terminal-find-input").is_none());
        assert!(!view.read_with(w, |v, cx| v.terminal.read(cx).scrolled_up()));
        w.simulate_keystrokes(find);
        w.simulate_input("error[1]");
        view.update(w, |view, _| {
            view.clear();
            view.output(&format!("gone\r\n界 eRrOr[1]\r\n{}", "ok\r\n".repeat(100)));
        });
        w.simulate_keystrokes("secondary-g");
        assert_eq!(copy_hit(w), "eRrOr[1]");
        w.simulate_keystrokes(find);
        w.simulate_keystrokes("escape");
        w.simulate_input("back at prompt");
        assert_eq!(sent.take().concat(), "back at prompt");
    }

    #[gpui::test]
    fn only_selected_server_output_can_be_added_to_chat(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        let (root, w) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Remote::new("earlier output\r\n", cx));
            view.read(cx).focus_handle(cx).focus(window, cx);
            gpui_component::Root::new(view, window, cx)
        });
        let view = root.read_with(w, |root, _| {
            root.view().clone().downcast::<Remote>().unwrap()
        });
        let added = Rc::new(RefCell::new(Vec::new()));
        let events = added.clone();
        w.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &crate::terminal::AddToChat, _| {
                events.borrow_mut().push(event.0.clone());
            })
            .detach();
        });
        w.simulate_resize(size(px(620.), px(280.)));
        let select = if cfg!(target_os = "macos") {
            "secondary-a"
        } else {
            "ctrl-shift-a"
        };
        w.simulate_keystrokes(select);
        w.simulate_keystrokes("shift-f10");
        w.run_until_parked();
        view.update(w, |view, _| {
            view.clear();
            view.output("build failed\r\n```\r\n");
        });
        w.simulate_keystrokes("down enter");
        assert!(added.borrow().is_empty());
        w.simulate_keystrokes(select);
        w.simulate_keystrokes("shift-f10");
        w.run_until_parked();
        w.simulate_keystrokes("down enter");
        assert_eq!(
            added.take(),
            ["Server terminal lines 1-2\n````text\nbuild failed\n```\n````\n"]
        );
        assert!(view.read_with(w, |v, cx| v.terminal.read(cx).selected_output().is_none()));
    }

    #[gpui::test]
    fn only_user_input_and_resize_leave_the_server_grid(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        let (view, w) = cx.add_window_view(|window, cx| {
            let view = Remote::new("https://example.invalid\r\n", cx).with_chat(false);
            view.focus_handle(cx).focus(window, cx);
            view
        });
        let sent = Rc::new(RefCell::new(Vec::new()));
        let events = sent.clone();
        w.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &Input, _| {
                events.borrow_mut().push(event.clone())
            })
            .detach();
        });
        w.write_to_clipboard(ClipboardItem::new_string("kept".into()));
        w.simulate_resize(size(px(628.), px(277.)));
        view.update(w, |view, _| {
            view.output("\x1b[31mred\x1b[0m\x1b[6n\x1b]10;?\x07\x1b]52;c;?\x07\x1b]52;c;Ynll\x07");
        });
        w.run_until_parked();
        let link = view.read_with(w, |view, cx| {
            assert!(view.feed.text().contains("red"));
            view.terminal.read(cx).place_of("https://example.invalid")
        });
        let secondary = w.update(|_, cx| Modifiers::secondary_key(cx));
        w.simulate_click(link, secondary);
        assert!(w.opened_url().is_none());
        assert_eq!(
            w.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("kept")
        );
        let sizes = sent.take();
        assert!(!sizes.is_empty());
        assert!(sizes.iter().all(|item| matches!(
            item,
            Input::Resize {
                cols: 1..=1000,
                rows: 1..=500
            }
        )));

        // A terminal-only attachment offers Copy first, even with a selection.
        w.simulate_keystrokes(if cfg!(target_os = "macos") {
            "secondary-a"
        } else {
            "ctrl-shift-a"
        });
        w.simulate_keystrokes("shift-f10");
        w.run_until_parked();
        w.simulate_keystrokes("down enter");
        assert_eq!(
            w.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap()
                .trim(),
            "https://example.invalid\nred"
        );
        assert!(sent.borrow().is_empty());

        w.simulate_input("k");
        w.simulate_keystrokes("enter");
        assert_eq!(
            sent.take(),
            [Input::Text("k".into()), Input::Text("\r".into())]
        );

        w.simulate_keystrokes("alt-left alt-right");
        assert_eq!(
            sent.take(),
            [Input::Text("\x1bb".into()), Input::Text("\x1bf".into())]
        );
        #[cfg(target_os = "macos")]
        {
            w.simulate_keystrokes(
                "secondary-left secondary-right secondary-backspace ctrl-c secondary-k",
            );
            assert_eq!(
                sent.take(),
                ["\x01", "\x05", "\x15", "\x03", "\x0c"].map(|key| Input::Text(key.into()))
            );
        }
        view.update(w, |view, _| view.output("\x1b[?1049h"));
        w.simulate_keystrokes("alt-left");
        assert_eq!(sent.take(), [Input::Text("\x1b[1;3D".into())]);
        view.update(w, |view, _| view.output("\x1b[?1049l"));

        let paste = if cfg!(target_os = "macos") {
            "secondary-v"
        } else {
            "ctrl-shift-v"
        };
        let maximum = "\u{1F30D}".repeat(32_768);
        w.write_to_clipboard(ClipboardItem::new_string(maximum.clone()));
        w.simulate_keystrokes(paste);
        assert_eq!(sent.take(), [Input::Text(maximum)]);
        w.write_to_clipboard(ClipboardItem::new_string("x".repeat(65_537)));
        w.simulate_keystrokes(paste);
        assert_eq!(sent.take(), [Input::Rejected]);

        view.update(w, |view, _| {
            view.output("\x1b[?2004h\x1b[");
            view.clear();
            view.output("after clear");
            assert_eq!(view.feed.text().trim(), "after clear");
        });
        w.write_to_clipboard(ClipboardItem::new_string("two\nlines".into()));
        w.simulate_keystrokes(paste);
        assert_eq!(
            sent.take(),
            [Input::Text("\x1b[200~two\rlines\x1b[201~".into())]
        );
    }
}
