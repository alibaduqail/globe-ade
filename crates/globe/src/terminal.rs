//! The chat retains this pane while hidden. Dropping Rio's entity ends its PTY.
use crate::{
    glyph,
    press::Serial,
    text_size::{self, TextSize},
    ui::{self, button},
};
use globe_core::{git::Checked, login_shell};
use gpui::{prelude::*, *};
use gpui_component::menu::ContextMenuExt;
use gpui_rio::{TerminalColor, TerminalStyle, TerminalTheme};
use std::path::PathBuf;

// Rio 0.1 uses GPUI's previous names for scroll events and handlers.
#[allow(deprecated)]
pub(crate) mod rio {
    // The macro takes items for the module it makes, as the crate's tests do.
    gpui_rio::__bind_gpui!(
        gpui,
        pub(super) mod screen {
            include!("terminal/screen.rs");
        }
    );
    pub(super) use __gpui_rio_adapter::screen::Search;
    #[cfg(test)]
    pub(crate) use __gpui_rio_adapter::screen::Source;
    pub(crate) use __gpui_rio_adapter::screen::{Feed, Program, Pumped, Shell};
    pub(super) use gpui_rio::__private::rio_vt::{crosswords::grid::Scroll, event::Msg};
}
use rio::{Program, Shell, Terminal};

/// The size of terminal text at the usual text size.
const USUAL_SIZE: f32 = 13.;

fn text_size(cx: &App) -> f32 {
    USUAL_SIZE * text_size::scale(cx)
}

/// Keeps the text of what `terminals` finds at the size the user chose.
pub(crate) fn follow_size<T: 'static, I: IntoIterator<Item = Entity<Terminal>>>(
    cx: &mut Context<T>,
    terminals: impl Fn(&T) -> I + 'static,
) {
    cx.observe_global::<TextSize>(move |this, cx| {
        let font_size = text_size(cx);
        for terminal in terminals(this) {
            terminal.update(cx, |terminal, cx| {
                terminal.set_text_size(font_size);
                cx.notify();
            });
        }
    })
    .detach();
}

pub(crate) fn screen(terminal: &Entity<Terminal>) -> impl IntoElement + use<> {
    Screen {
        terminal: terminal.clone(),
        origin: Origin::Script,
    }
}

#[derive(Clone)]
enum Origin {
    Tab(WeakEntity<TerminalPane>),
    Script,
    Remote(WeakEntity<remote::Remote>),
}

#[derive(Clone, IntoElement)]
struct Screen {
    terminal: Entity<Terminal>,
    origin: Origin,
}

impl RenderOnce for Screen {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let terminal = self.terminal.clone();
        let hears = self.clone();
        let origin = self.origin.clone();
        let local = !matches!(origin, Origin::Remote(_));
        // These come before the terminal's own, which would scroll or select.
        let first = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let (terminal, over) = (hears.terminal.clone(), hitbox.clone());
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if local
                        && phase.capture()
                        && over.should_handle_scroll(window)
                        && terminal.update(cx, |terminal, _| terminal.wheel(event))
                    {
                        cx.stop_propagation();
                    }
                });
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if !phase.capture() || !hitbox.is_hovered(window) {
                        return;
                    }
                    if event.button == MouseButton::Right {
                        hears.terminal.read(cx).focus_handle().focus(window, cx);
                        return;
                    }
                    if event.button != MouseButton::Left {
                        return;
                    }
                    if event.modifiers.secondary(cx)
                        && let Some(link) = hears.link_at(event.position, cx)
                    {
                        cx.stop_propagation();
                        link.open(window, cx);
                    } else if event.click_count >= 2 {
                        hears
                            .terminal
                            .update(cx, |term, cx| term.select_at(event, window, cx));
                        cx.stop_propagation();
                    }
                });
            },
        );
        let drawn = terminal.clone();
        let last = canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                drawn.update(cx, |terminal, cx| terminal.paint_readable(window, cx));
                // Rio sends resize from paint without a notification. Drain once
                // after that paint, without a timer or another frame.
                if let Origin::Remote(view) = origin {
                    window.defer(cx, move |_, cx| {
                        let _ = view.update(cx, |view, cx| view.drain(cx));
                    });
                }
            },
        );
        use rio::Scroll;
        let grid = div()
            .key_context("Terminal")
            .capture_key_down(window.listener_for(&terminal, Terminal::prompt_key))
            .on_action(
                window.listener_for(&terminal, |term, _: &ClearTerminal, _, cx| {
                    term.clear_prompt(cx)
                }),
            )
            .on_action(
                window.listener_for(&terminal, |term, _: &TerminalPageUp, _, cx| {
                    term.scroll_output(Scroll::PageUp, cx)
                }),
            )
            .on_action(
                window.listener_for(&terminal, |term, _: &TerminalPageDown, _, cx| {
                    term.scroll_output(Scroll::PageDown, cx)
                }),
            )
            .on_action(
                window.listener_for(&terminal, |term, _: &TerminalStart, _, cx| {
                    term.scroll_output(Scroll::Top, cx)
                }),
            )
            .on_action(
                window.listener_for(&terminal, |term, _: &TerminalEnd, _, cx| term.go_to_end(cx)),
            )
            .on_action(
                window.listener_for(&terminal, |term, _: &SelectTerminalOutput, _, cx| {
                    term.select_all_output(cx)
                }),
            )
            .relative()
            .size_full()
            .child(first.absolute().inset_0())
            .child(terminal.clone())
            .child(last.absolute().inset_0());
        let is_tab = matches!(self.origin, Origin::Tab(_));
        let grid = grid.context_menu(move |menu, window, cx| self.menu(menu, window, cx));
        let body = div()
            .flex_1()
            .min_h_0()
            .when(is_tab, |outer| outer.key_context("TerminalTabs"))
            .child(grid);
        find::with_find(terminal, body, window, cx)
    }
}

actions!(
    globe,
    [
        NewTerminal,
        CloseTerminal,
        NextTerminal,
        PreviousTerminal,
        SplitTerminal,
        StackTerminal,
        ClearTerminal,
        TerminalPageUp,
        TerminalPageDown,
        TerminalStart,
        TerminalEnd,
        SelectTerminalOutput
    ]
);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalAction {
    New,
    Split(Axis),
    Restart,
    End,
}

#[derive(Clone, Copy)]
pub(crate) struct TerminalRequest {
    pub action: TerminalAction,
    pub pane: EntityId,
    tab: Serial,
}

impl EventEmitter<TerminalRequest> for TerminalPane {}

pub(crate) struct AddToChat(pub String);
impl EventEmitter<AddToChat> for TerminalPane {}
impl EventEmitter<crate::live::OpenFile> for TerminalPane {}

const MAX_SPLIT: usize = 4;

struct Group {
    axis: Axis,
    tabs: Vec<Session>,
}

struct Session {
    number: Serial,
    cwd: PathBuf,
    terminal: Result<(Entity<Terminal>, Option<Shell>), String>,
    focus: FocusHandle,
    _focused: Subscription,
}

pub(crate) struct TerminalPane {
    copy_of: Option<SharedString>,
    groups: Vec<Group>,
    selected: (usize, usize),
    next: usize,
    strip: ScrollHandle,
    asking: Option<TerminalAction>,
}

mod find;
mod links;
mod menu;
pub(crate) mod remote;
mod tabs;
mod view;

pub(crate) fn style(ground: ui::Shade, cx: &App) -> TerminalStyle {
    let color = |hex: u32| {
        let [_, r, g, b] = hex.to_be_bytes();
        TerminalColor { r, g, b }
    };
    let ground = u32::from(Rgba::from(ground));
    let ansi = [
        0x484657, 0xff918e, 0x92d9ab, 0xf0ce84, 0x8dbaf7, 0xc4a4f8, 0x86d9dc, 0xdedce6, 0x858296,
        0xffb5af, 0xb1f1c5, 0xffe4a8, 0xb0d3ff, 0xdfc8ff, 0xa7f4f3, 0xffffff,
    ];
    TerminalStyle {
        // The ground shows through around it, so that its round corners do too.
        theme: TerminalTheme::new(color(ground >> 8), color(0xeae8f2), ansi.map(color)),
        font_family: ui::code(cx).to_string(),
        font_size: text_size(cx),
    }
}

#[cfg(test)]
mod tests {
    use super::{TerminalAction, TerminalPane, TerminalRequest, TextSize, USUAL_SIZE};
    use globe_core::git::Workspace;
    use gpui::{
        AppContext, Entity, Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext,
        VisualTestContext, point, px, size,
    };
    use gpui_component::Root;
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    type Actions = Rc<Cell<Option<TerminalAction>>>;

    fn open(cx: &mut TestAppContext) -> (Entity<TerminalPane>, Actions, &mut VisualTestContext) {
        cx.update(crate::initialize);
        cx.executor().allow_parking();
        let folder = Workspace::Project(std::env::temp_dir()).check().unwrap();
        let (root, cx) = cx.add_window_view(|window, cx| {
            let pane = cx.new(|cx| TerminalPane::new(folder, None, window, cx));
            Root::new(pane, window, cx)
        });
        let pane = root.read_with(cx, |root, _| root.view().clone().downcast().unwrap());
        let actions = Actions::default();
        let seen = actions.clone();
        cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, request: &TerminalRequest, _| {
                seen.set(Some(request.action));
            })
            .detach();
        });
        cx.simulate_resize(size(px(700.), px(400.)));
        // Someone types once there is a prompt. What reads the start files of the
        // shell could take the keys that come before.
        wait_for(&pane, cx, "a prompt", |cx| {
            !text(&pane, cx).trim().is_empty()
        });
        (pane, actions, cx)
    }

    /// What the terminal shows, and what has scrolled away.
    fn text(pane: &Entity<TerminalPane>, cx: &mut VisualTestContext) -> String {
        pane.read_with(cx, |pane, cx| {
            let Ok((terminal, _)) = &pane.active().terminal else {
                panic!("no shell")
            };
            terminal.read(cx).text()
        })
    }

    fn wait_for(
        pane: &Entity<TerminalPane>,
        cx: &mut VisualTestContext,
        what: &str,
        ready: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready(cx) {
            if Instant::now() > deadline {
                panic!("waited for {what} in:\n{}", text(pane, cx).trim_end());
            }
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
        }
    }

    fn enter(cx: &mut VisualTestContext, command: &str) {
        cx.simulate_input(command);
        cx.simulate_keystrokes("enter");
    }

    /// Waits until the program has written `text` at the start of a line, which
    /// the command that was typed doesn't.
    fn wait_for_line(pane: &Entity<TerminalPane>, cx: &mut VisualTestContext, start: &str) {
        wait_for(pane, cx, start, |cx| {
            let text = text(pane, cx);
            text.lines().any(|line| line.starts_with(start))
        });
    }

    fn click(cx: &mut VisualTestContext, name: &'static str) {
        let at = cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("missing {name}"));
        cx.simulate_click(at.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn ending_a_terminal_asks_while_a_command_runs(cx: &mut TestAppContext) {
        let (pane, actions, cx) = open(cx);
        // The program says it, so it has the keyboard by then.
        enter(cx, "sh -c 'echo ready; sleep 60; :'");
        wait_for_line(&pane, cx, "ready");
        click(cx, "terminal-end");
        assert!(actions.get().is_none());
        click(cx, "terminal-keep");
        click(cx, "terminal-restart");
        assert!(actions.get().is_none());
        click(cx, "terminal-restart-anyway");
        assert!(actions.take() == Some(TerminalAction::Restart));
        click(cx, "terminal-keep");
        cx.simulate_keystrokes("ctrl-c");
        // The tty can echo input before the shell regains the foreground and
        // prints its prompt. Put the marker on a line of its own in either order.
        wait_for(&pane, cx, "the shell to regain the keyboard", |cx| {
            pane.read_with(
                cx,
                |pane, _| matches!(&pane.active().terminal, Ok((_, Some(shell))) if !shell.busy()),
            )
        });
        enter(cx, r"printf '\n%s\n' id''le");
        wait_for_line(&pane, cx, "idle");
        click(cx, "terminal-end");
        assert!(actions.get() == Some(TerminalAction::End));
    }

    #[gpui::test]
    fn an_open_terminal_takes_the_size_that_all_text_has(cx: &mut TestAppContext) {
        let (pane, _, cx) = open(cx);
        cx.update(|_, cx| cx.set_global(TextSize::from(150)));
        pane.read_with(cx, |pane, cx| {
            let terminal = pane.active().terminal.as_ref().ok().unwrap().0.read(cx);
            assert_eq!(terminal.text_size(), USUAL_SIZE * 1.5);
        });
    }

    #[gpui::test]
    fn terminal_scroll_and_selection_include_retained_output(cx: &mut TestAppContext) {
        let (pane, _, cx) = open(cx);
        enter(
            cx,
            "i=0; while [ $i -lt 120 ]; do echo line-$i; i=$((i+1)); done",
        );
        wait_for_line(&pane, cx, "line-119");
        let reading_history = |cx: &mut VisualTestContext| {
            pane.read_with(cx, |pane, cx| {
                pane.active().screen().unwrap().read(cx).scrolled_up()
            })
        };
        cx.simulate_keystrokes("shift-pageup");
        assert!(reading_history(cx));
        cx.simulate_keystrokes("shift-pagedown");
        assert!(!reading_history(cx));
        cx.simulate_keystrokes("secondary-shift-home");
        assert!(reading_history(cx));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "secondary-a secondary-c"
        } else {
            "ctrl-shift-a ctrl-shift-c"
        });
        let copied = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(copied.lines().any(|s| s == "line-0"));
        assert!(copied.lines().any(|s| s == "line-119"));
        cx.simulate_keystrokes("secondary-shift-end");
        assert!(!reading_history(cx));
        click(cx, "terminal-find-open");
        cx.simulate_input("line-0");
        assert!(reading_history(cx));
        click(cx, "terminal-find-close");
        cx.simulate_keystrokes("secondary-shift-end");
        assert!(!reading_history(cx));
    }

    #[gpui::test]
    fn a_full_screen_program_hears_the_wheel(cx: &mut TestAppContext) {
        let (pane, _, cx) = open(cx);
        // Raw keys, so that an arrow arrives before Enter.
        enter(
            cx,
            r"stty raw -echo; printf '\033[?1049hrea''dy\r\n'; dd bs=1 count=6 2>/dev/null | od -An -c; stty sane; sleep 60",
        );
        wait_for_line(&pane, cx, "ready");
        let position = cx.debug_bounds("terminal-pane").unwrap().center();
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., -2.)),
            ..Default::default()
        });
        wait_for(&pane, cx, "two presses of Down", |cx| {
            text(&pane, cx).replace(' ', "").contains(r"033[B033[B")
        });
    }

    #[gpui::test]
    fn terminal_menu_uses_the_selected_word_or_line(cx: &mut TestAppContext) {
        let (pane, _, cx) = open(cx);
        let added = Rc::new(Cell::new(None));
        let record = added.clone();
        cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, event: &super::AddToChat, _| {
                record.set(Some(event.0.clone()));
            })
            .detach();
        });
        enter(cx, "clear; printf 'compil''ation failed\\n'");
        wait_for_line(&pane, cx, "compilation failed");
        let position = pane.read_with(cx, |pane, cx| {
            pane.active()
                .screen()
                .unwrap()
                .read(cx)
                .place_of("compilation")
        });
        let select = |click_count, cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                click_count,
                button: MouseButton::Left,
                ..Default::default()
            });
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        };
        select(2, cx);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "secondary-c"
        } else {
            "ctrl-shift-c"
        });
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("compilation")
        );
        select(3, cx);
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        let context = added.take().expect("Add to chat");
        assert!(context.starts_with("Terminal 1 line "));
        assert!(context.contains("\ncompilation failed\n"));
        assert!(!context.contains("printf"));
    }

    #[gpui::test]
    fn a_link_opens_only_with_the_key_held(cx: &mut TestAppContext) {
        let (pane, _, cx) = open(cx);
        let files = Rc::new(Cell::new(None));
        let seen = files.clone();
        cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, file: &crate::live::OpenFile, _| {
                seen.set(Some(file.clone()));
            })
            .detach();
        });
        enter(
            cx,
            r"clear; printf 'https://glo''be.example/a.\nsrc/test.rs:27:4\n../elsewhere.rs:12\n'",
        );
        wait_for_line(&pane, cx, "https://globe.example/a.");
        let place = |text, cx: &mut VisualTestContext| {
            pane.read_with(cx, |pane, cx| {
                let terminal = pane.active().terminal.as_ref().ok().unwrap().0.read(cx);
                terminal.place_of(text)
            })
        };
        let at = place("https://globe.example", cx);
        cx.simulate_click(at, Modifiers::default());
        assert!(cx.opened_url().is_none());
        let held = cx.update(|_, cx| Modifiers::secondary_key(cx));
        cx.simulate_mouse_down(at, MouseButton::Left, held);
        assert_eq!(cx.opened_url().unwrap(), "https://globe.example/a");
        cx.simulate_mouse_up(at, MouseButton::Left, held);
        let file = place("src/test.rs", cx);
        cx.simulate_click(file, Modifiers::default());
        assert!(files.take().is_none());
        cx.simulate_click(file, held);
        assert_eq!(
            files.take(),
            Some(crate::live::OpenFile {
                path: "src/test.rs".into(),
                line: Some(27)
            })
        );
        let outside = place("../elsewhere.rs", cx);
        cx.simulate_click(outside, held);
        assert!(files.take().is_none());
        enter(
            cx,
            r"clear; printf '\033]8;;https://other.example/\007see details\033]8;;\007\n'",
        );
        wait_for_line(&pane, cx, "see details");
        let hidden = place("see details", cx);
        cx.simulate_click(hidden, held);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(cx.opened_url().unwrap(), "https://globe.example/a");
        cx.simulate_click(hidden, held);
        cx.simulate_prompt_answer("Open link");
        cx.run_until_parked();
        assert_eq!(cx.opened_url().unwrap(), "https://other.example/");
    }
}
