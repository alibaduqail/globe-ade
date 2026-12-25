//! The chat retains this pane while hidden. Dropping Rio's entity ends its PTY.
use crate::{
    press::Fixed,
    ui::{self, button},
};
use globe_core::{git::Checked, login_shell};
use gpui::{prelude::*, *};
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
    #[cfg(test)]
    pub(crate) use __gpui_rio_adapter::screen::Source;
    pub(crate) use __gpui_rio_adapter::screen::{Feed, Program, Pumped, Shell};
}
use rio::{Program, Shell, Terminal};

actions!(terminal, [LargerText, SmallerText, UsualTextSize]);

/// The size of the text in every terminal and in Run, for as long as Globe runs.
struct TextSize(f32);
impl Global for TextSize {}
const USUAL_SIZE: f32 = 13.;

fn text_size(cx: &App) -> f32 {
    cx.try_global::<TextSize>()
        .map_or(USUAL_SIZE, |size| size.0)
}

fn set_text_size(size: f32, cx: &mut App) {
    cx.set_global(TextSize(size.clamp(9., 36.)));
}

/// Keeps the text of what `terminal` finds at the size the user chose.
pub(crate) fn follow_size<T: 'static>(
    cx: &mut Context<T>,
    terminal: impl Fn(&T) -> Option<Entity<Terminal>> + 'static,
) {
    cx.observe_global::<TextSize>(move |this, cx| {
        if let Some(terminal) = terminal(this) {
            let font_size = text_size(cx);
            terminal.update(cx, |terminal, cx| {
                terminal.set_text_size(font_size);
                cx.notify();
            });
        }
    })
    .detach();
}

/// Draws a terminal, with the keys and clicks that gpui-rio has no use for.
pub(crate) fn screen(terminal: &Entity<Terminal>) -> Div {
    let hears = terminal.clone();
    // These come before the terminal's own, which would scroll or select.
    let first = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let (terminal, over) = (hears.clone(), hitbox.clone());
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase.capture()
                    && over.should_handle_scroll(window)
                    && terminal.update(cx, |terminal, _| terminal.wheel(event))
                {
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase.capture()
                    && event.button == MouseButton::Left
                    && event.modifiers.secondary(cx)
                    && hitbox.is_hovered(window)
                    && let Some(link) = hears.read(cx).link_at(event.position)
                {
                    cx.stop_propagation();
                    cx.open_url(&link);
                }
            });
        },
    );
    let drawn = terminal.clone();
    let last = canvas(
        |_, _, _| {},
        move |_, (), window, cx| {
            drawn.update(cx, |terminal, cx| terminal.paint_readable(window, cx));
        },
    );
    div()
        .key_context("Terminal")
        .relative()
        .size_full()
        .on_action(|_: &LargerText, _, cx| set_text_size(text_size(cx) + 1., cx))
        .on_action(|_: &SmallerText, _, cx| set_text_size(text_size(cx) - 1., cx))
        .on_action(|_: &UsualTextSize, _, cx| set_text_size(USUAL_SIZE, cx))
        .child(first.absolute().inset_0())
        .child(terminal.clone())
        .child(last.absolute().inset_0())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalAction {
    Restart,
    End,
}
impl EventEmitter<TerminalAction> for TerminalPane {}

pub(crate) struct TerminalPane {
    cwd: PathBuf,
    shell: String,
    terminal: Result<(Entity<Terminal>, Shell), String>,
    focus: FocusHandle,
    /// What was pressed while a command was running.
    asking: Option<TerminalAction>,
}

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

impl TerminalPane {
    pub fn new(cwd: Checked, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cwd = cwd.into_path();
        let shell = if cfg!(test) {
            "/bin/sh".into()
        } else {
            login_shell::program().display().to_string()
        };
        let program = Program {
            path: shell.clone(),
            args: vec!["-l".into()],
            folder: cwd.clone(),
            variables: Vec::new(),
        };
        let terminal = Terminal::shell(program, style(ui::CARD, cx), cx);
        let terminal = terminal.map_err(|error| error.to_string());
        follow_size(cx, |pane: &Self| {
            let terminal = pane.terminal.as_ref().ok();
            terminal.map(|(terminal, _)| terminal.clone())
        });
        let focus = match &terminal {
            Ok((term, _)) => {
                cx.observe(term, |_, term, cx| {
                    if !term.read(cx).is_alive() {
                        cx.notify();
                    }
                })
                .detach();
                term.update(cx, |term, cx| term.focus(window, cx));
                term.read(cx).focus_handle()
            }
            Err(_) => {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                focus
            }
        };
        Self {
            cwd,
            shell,
            terminal,
            focus,
            asking: None,
        }
    }

    /// Ends the shell now, or first asks if that would end a command too.
    fn end(&mut self, action: TerminalAction, cx: &mut Context<Self>) {
        if matches!(&self.terminal, Ok((term, shell)) if term.read(cx).is_alive() && shell.busy()) {
            self.asking = Some(action);
            cx.notify();
        } else {
            cx.emit(action);
        }
    }

    pub fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let exited = self
            .terminal
            .as_ref()
            .is_ok_and(|(term, _)| !term.read(cx).is_alive());
        let path = self.cwd.display().to_string();
        let header = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(38.))
            .px(px(12.))
            .gap(px(8.))
            .bg(rgba(0xffffff08))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Terminal"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .text_color(ui::MUTED)
                    .child(path),
            )
            .when(exited, |s| {
                s.child(
                    div()
                        .debug_selector(|| "terminal-exited".into())
                        .text_color(ui::WARNING)
                        .child("Exited"),
                )
            })
            .map(|header| match self.asking.filter(|_| !exited) {
                Some(action) => {
                    let (id, title) = match action {
                        TerminalAction::Restart => ("terminal-restart-anyway", "Restart anyway"),
                        TerminalAction::End => ("terminal-end-anyway", "End anyway"),
                    };
                    header
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(ui::WARNING)
                                .child("A command is still running."),
                        )
                        .child(
                            button("terminal-keep", "Keep it")
                                .small()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|pane, _, _, cx| {
                                    pane.asking = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            button(id, title)
                                .small()
                                .danger()
                                .acts_on(Fixed)
                                .on_click(cx.listener(move |_, _, _, cx| cx.emit(action))),
                        )
                }
                None => header
                    .child(
                        button("terminal-restart", "Restart")
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|pane, _, _, cx| {
                                pane.end(TerminalAction::Restart, cx);
                            })),
                    )
                    .child(
                        button("terminal-end", "End")
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|pane, _, _, cx| {
                                pane.end(TerminalAction::End, cx);
                            })),
                    ),
            });

        let body = div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .px(px(12.))
            .py(px(8.));
        div()
            .debug_selector(|| "terminal-pane".into())
            // Some shortcuts belong to the shell in here.
            .key_context("Terminal")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_size(px(12.))
            .text_color(ui::TEXT)
            .child(header)
            .child(match &self.terminal {
                Ok((term, _)) => body.child(screen(term)),
                Err(error) => body
                    .track_focus(&self.focus)
                    .debug_selector(|| "terminal-error".into())
                    .text_color(ui::DANGER)
                    .child(format!("Could not start {}. {error}", self.shell)),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{TerminalAction, TerminalPane, USUAL_SIZE, text_size};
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
            let pane = cx.new(|cx| TerminalPane::new(folder, window, cx));
            Root::new(pane, window, cx)
        });
        let pane = root.read_with(cx, |root, _| root.view().clone().downcast().unwrap());
        let actions = Actions::default();
        let seen = actions.clone();
        cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, action: &TerminalAction, _| {
                seen.set(Some(*action));
            })
            .detach();
        });
        cx.simulate_resize(size(px(700.), px(400.)));
        cx.run_until_parked();
        (pane, actions, cx)
    }

    fn wait_for(
        cx: &mut VisualTestContext,
        what: &str,
        ready: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready(cx) {
            assert!(Instant::now() < deadline, "waited for {what}");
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
    fn wait_for_line(pane: &Entity<TerminalPane>, cx: &mut VisualTestContext, text: &str) {
        wait_for(cx, text, |cx| {
            pane.read_with(cx, |pane, cx| {
                let Ok((terminal, _)) = &pane.terminal else {
                    panic!("no shell")
                };
                terminal
                    .read(cx)
                    .text()
                    .lines()
                    .any(|line| line.starts_with(text))
            })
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
        enter(cx, "echo id''le");
        wait_for_line(&pane, cx, "idle");
        click(cx, "terminal-end");
        assert!(actions.get() == Some(TerminalAction::End));
    }

    #[gpui::test]
    fn the_keys_for_text_size_change_every_terminal(cx: &mut TestAppContext) {
        let (_pane, _, cx) = open(cx);
        let size = |cx: &mut VisualTestContext| cx.update(|_, cx| text_size(cx));
        cx.simulate_keystrokes("secondary-= secondary-= secondary--");
        assert_eq!(size(cx), USUAL_SIZE + 1.);
        cx.simulate_keystrokes("secondary-0");
        assert_eq!(size(cx), USUAL_SIZE);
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
        wait_for(cx, "two presses of Down", |cx| {
            pane.read_with(cx, |pane, cx| {
                let text = pane.terminal.as_ref().ok().unwrap().0.read(cx).text();
                text.replace(' ', "").contains(r"033[B033[B")
            })
        });
    }

    #[gpui::test]
    fn a_link_opens_only_with_the_key_held(cx: &mut TestAppContext) {
        let (pane, _, cx) = open(cx);
        enter(cx, r"clear; printf 'https://glo''be.example/a.\n'");
        wait_for_line(&pane, cx, "https://globe.example/a.");
        let at = pane.read_with(cx, |pane, cx| {
            let terminal = pane.terminal.as_ref().ok().unwrap().0.read(cx);
            terminal.place_of("https://globe.example")
        });
        cx.simulate_click(at, Modifiers::default());
        assert!(cx.opened_url().is_none());
        let held = cx.update(|_, cx| Modifiers::secondary_key(cx));
        cx.simulate_mouse_down(at, MouseButton::Left, held);
        assert_eq!(cx.opened_url().unwrap(), "https://globe.example/a");
    }
}
