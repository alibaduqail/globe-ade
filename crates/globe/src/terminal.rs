//! The chat retains this pane while hidden. Dropping Rio's entity ends its PTY.
use gpui::{prelude::*, *};
use gpui_rio::{TerminalColor, TerminalOptions, TerminalStyle, TerminalTheme};
use std::path::{Path, PathBuf};

// Rio 0.1 uses GPUI's previous names for scroll events and handlers.
#[allow(deprecated)]
mod rio {
    gpui_rio::bind_gpui!(gpui);
}
use rio::Terminal;

pub(crate) struct Closed;
impl EventEmitter<Closed> for TerminalPane {}

pub(crate) struct TerminalPane {
    cwd: PathBuf,
    shell: String,
    terminal: Result<Entity<Terminal>, String>,
    focus: FocusHandle,
}

const BACKGROUND: u32 = 0x17161e;

fn style() -> TerminalStyle {
    let color = |hex: u32| {
        let [_, r, g, b] = hex.to_be_bytes();
        TerminalColor { r, g, b }
    };
    let ansi = [
        0x484657, 0xff918e, 0x92d9ab, 0xf0ce84, 0x8dbaf7, 0xc4a4f8, 0x86d9dc, 0xdedce6, 0x858296,
        0xffb5af, 0xb1f1c5, 0xffe4a8, 0xb0d3ff, 0xdfc8ff, 0xa7f4f3, 0xffffff,
    ];
    TerminalStyle {
        theme: TerminalTheme::new(color(BACKGROUND), color(0xeae8f2), ansi.map(color)),
        font_family: "Menlo".into(),
        font_size: 13.,
    }
}

impl TerminalPane {
    pub fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|shell| Path::new(shell).is_absolute())
            .unwrap_or_else(|| "/bin/zsh".into());
        Self::start(shell, cwd, window, cx)
    }

    fn start(shell: String, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let options = TerminalOptions::new(&shell, &cwd, style());
        let terminal = Terminal::spawn(options, cx).map_err(|error| error.to_string());
        let focus = match &terminal {
            Ok(term) => {
                cx.observe(term, |_, term, cx| {
                    if !term.read(cx).is_alive() {
                        cx.notify();
                    }
                })
                .detach();
                // Rio exposes focus(), but keeps its input handle private.
                term.update(cx, |term, cx| term.focus(window, cx));
                window.focused(cx).expect("Rio focused its input")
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
        }
    }

    pub fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_shrink_0()
        .px(px(9.))
        .py(px(4.))
        .rounded(px(6.))
        .bg(rgba(0xffffff0c))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xffffff1a)))
        .child(label)
}

impl Render for TerminalPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let exited = self
            .terminal
            .as_ref()
            .is_ok_and(|term| !term.read(cx).is_alive());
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
            .border_color(rgba(0xffffff13))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Terminal"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .text_color(rgb(0xaaa7b7))
                    .child(path),
            )
            .when(exited, |s| {
                s.child(
                    div()
                        .debug_selector(|| "terminal-exited".into())
                        .text_color(rgb(0xf0ce84))
                        .child("Exited"),
                )
            })
            .child(button("terminal-restart", "Restart").on_click(cx.listener(
                |this, _, window, cx| {
                    *this = Self::start(this.shell.clone(), this.cwd.clone(), window, cx);
                    cx.notify();
                },
            )))
            .child(
                button("terminal-end", "End").on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
            );

        let body = div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .px(px(12.))
            .py(px(8.));
        div()
            .debug_selector(|| "terminal-pane".into())
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(BACKGROUND))
            .text_size(px(12.))
            .text_color(rgb(0xdddce5))
            .child(header)
            .child(match &self.terminal {
                Ok(term) => body.child(term.clone()),
                Err(error) => body
                    .track_focus(&self.focus)
                    .debug_selector(|| "terminal-error".into())
                    .text_color(rgb(0xffafa8))
                    .child(format!("Could not start {}. {error}", self.shell)),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::TerminalPane;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn restart(cx: &mut VisualTestContext) {
        let button = cx.debug_bounds("terminal-restart").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("terminal-error").is_none());
        assert!(cx.debug_bounds("terminal-exited").is_none());
    }

    #[gpui::test]
    fn retry_and_restart_run_an_interactive_shell_in_the_checkout(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        let project = tempfile::tempdir().unwrap();
        let cwd = project.path().join("worktree ' $HOME");
        let (_pane, cx) = cx.add_window_view(|window, cx| {
            TerminalPane::start("/bin/sh".into(), cwd.clone(), window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("terminal-error").is_some());
        fs::create_dir(&cwd).unwrap();

        for name in ["first", "second"] {
            restart(cx);
            cx.simulate_input(&format!("test -t 0 && test -t 1 && printf ready > {name}"));
            cx.simulate_keystrokes("enter ctrl-d");
            let deadline = Instant::now() + Duration::from_secs(5);
            while cx.debug_bounds("terminal-exited").is_none() {
                assert!(Instant::now() < deadline, "shell did not exit after Ctrl+D");
                std::thread::sleep(Duration::from_millis(10));
                cx.executor().advance_clock(Duration::from_millis(20));
                cx.run_until_parked();
            }
            assert_eq!(fs::read_to_string(cwd.join(name)).unwrap(), "ready");
        }
    }
}
