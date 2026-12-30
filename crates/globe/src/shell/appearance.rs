//! Appearance lives on this device. Project gradients stay in the workspace settings.
mod agent;
mod palette;
pub(super) mod rows;

use super::{Panel, Shell};
use crate::{
    press::{Fixed, Serial},
    theme::{
        appearance::{BUILT_INS, Color, Colors, Design, Mode, Preferences, Tone},
        paint::Role as ColorRole,
    },
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Theme, ThemeMode,
    input::{Input, InputEvent, InputState},
};

#[derive(Default)]
enum View {
    #[default]
    Project,
    Themes,
    Review(Box<agent::Review>),
    Edit(Box<Editor>),
    Remove(String),
    Fonts {
        kind: Typeface,
        search: Entity<InputState>,
        families: Option<Vec<String>>,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Typeface {
    Text,
    Code,
}

struct Editor {
    original: Option<String>,
    source: Design,
    name: Entity<InputState>,
    canvas: Entity<InputState>,
    accent: Entity<InputState>,
    text: Entity<InputState>,
    more: bool,
    muted: Entity<InputState>,
    sidebar: Entity<InputState>,
    raised: Entity<InputState>,
    message: Entity<InputState>,
    code: Entity<InputState>,
}

#[derive(Default)]
pub(super) struct Appearance {
    prefs: Preferences,
    system: Tone,
    contrast: bool,
    view: View,
    notice: Option<&'static str>,
    dialog: Option<Task<()>>,
    loading: bool,
    unreadable: bool,
    writing: Option<Task<()>>,
    revision: usize,
    undo: Option<Preferences>,
    problem: Option<&'static str>,
}

impl Appearance {
    pub(super) fn close(&mut self) {
        self.view = View::Project;
        self.dialog = None;
        self.notice = None;
    }

    pub(super) fn expanded(&self) -> bool {
        !matches!(self.view, View::Project)
    }

    fn apply(&mut self, cx: &mut App) {
        cx.set_window_appearance(match self.prefs.mode {
            Mode::System => None,
            Mode::Light => Some(WindowAppearance::Light),
            Mode::Dark => Some(WindowAppearance::Dark),
        });
        #[cfg(target_os = "macos")]
        if self.prefs.mode == Mode::System {
            self.system = system(cx.window_appearance());
        }
        let tone = self.prefs.mode.resolve(self.system);
        ui::set_palette(tone, self.prefs.current(self.system));
        let mode = match tone {
            Tone::Dark => ThemeMode::Dark,
            Tone::Light => ThemeMode::Light,
        };
        if cx.theme().mode != mode {
            Theme::change(mode, None, cx);
        }
        let original = Theme::default();
        Theme::update(cx, |theme| {
            theme.font_family = self
                .prefs
                .text_font
                .clone()
                .map(Into::into)
                .unwrap_or(original.font_family);
            theme.mono_font_family = self
                .prefs
                .code_font
                .clone()
                .map(Into::into)
                .unwrap_or(original.mono_font_family);
            let colors = &mut theme.colors;
            colors.background = ui::CARD.into();
            colors.foreground = ui::TEXT.into();
            colors.popover = ui::FLOATING.into();
            colors.popover_foreground = ui::STRONG.into();
            colors.muted = ui::RAISED.into();
            colors.muted_foreground = ui::MUTED.into();
            colors.table_head_foreground = ui::MUTED.into();
            colors.link = ui::LINK.into();
            colors.link_hover = ui::STRONG.into();
            colors.border = ui::BORDER.into();
            colors.input = ui::BORDER.into();
            colors.ring = ui::ACCENT.into();
            colors.caret = ui::STRONG.into();
            colors.primary = ui::ACCENT.into();
            colors.primary_foreground = ui::ON_ACCENT.into();
            colors.selection = ui::ASKS.into();
        });
        crate::live::colour_code(cx);
    }
}

fn system(appearance: WindowAppearance) -> Tone {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Tone::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => Tone::Light,
    }
}

impl Shell {
    pub(super) fn load_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance.system = system(window.appearance());
        self.appearance.contrast = ui::sight().contrast;
        let Some(path) = self
            .preferences
            .as_ref()
            .map(|p| p.with_file_name("appearance.json"))
        else {
            self.appearance.apply(cx);
            return;
        };
        self.appearance.loading = true;
        let read = cx.background_spawn(async move { Preferences::read(&path) });
        cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let state = &mut shell.appearance;
                state.loading = false;
                match result {
                    Ok(prefs) => state.prefs = prefs,
                    Err(_) => {
                        state.unreadable = true;
                        state.problem = Some("Couldn’t read appearance.json. Changes apply until you quit. Your file is untouched.");
                    }
                }
                state.apply(cx);
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn sync_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.appearance;
        let previous = state.prefs.mode.resolve(state.system);
        state.system = system(window.appearance());
        let contrast = ui::sight().contrast;
        if previous != state.prefs.mode.resolve(state.system) || state.contrast != contrast {
            state.contrast = contrast;
            state.apply(cx);
            cx.notify();
        }
    }

    fn apply_appearance(&mut self, cx: &mut Context<Self>) {
        self.clear_theme_tool(cx);
        self.appearance.undo = None;
        self.save_appearance(None, cx);
    }

    fn save_appearance(&mut self, change: Option<agent::Save>, cx: &mut Context<Self>) {
        let state = &mut self.appearance;
        state.apply(cx);
        cx.notify();
        if state.unreadable || state.loading {
            return;
        }
        let Some(path) = self
            .preferences
            .as_ref()
            .map(|p| p.with_file_name("appearance.json"))
        else {
            state.problem = Some("No local profile is available. Changes apply until you quit.");
            return;
        };
        let prefs = state.prefs.clone();
        let expected = state.undo.clone();
        let previous = state.writing.take();
        state.revision += 1;
        let revision = state.revision;
        state.writing = Some(cx.spawn(async move |shell, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx
                .background_spawn(async move {
                    if let Some(expected) = expected
                        && Preferences::read(&path)? != expected
                    {
                        return Err(std::io::ErrorKind::InvalidData.into());
                    }
                    prefs.write(&path)
                })
                .await;
            let _ = shell.update(cx, |s, cx| {
                let saved = result.is_ok();
                if s.appearance.revision == revision {
                    s.appearance.writing = None;
                    s.appearance.problem = result
                        .err()
                        .map(|_| "Couldn’t save appearance.json. Changes apply until you quit.");
                    cx.notify();
                }
                if let Some(change) = change {
                    s.theme_saved(change, revision, saved, cx);
                }
            });
        }));
    }

    pub(super) fn cycle_appearance(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if !self.appearance.loading {
            self.appearance.prefs.mode = self.appearance.prefs.mode.next();
            self.apply_appearance(cx);
        }
    }

    pub(super) fn open_themes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(Panel::Appearance, window, cx);
        self.appearance.view = View::Themes;
        self.appearance.notice = None;
        self.page_scroll.set_offset(Point::default());
        self.focus_page(window, cx);
        cx.notify();
    }

    pub(super) fn appearance_bar(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.appearance;
        let modes = [
            ("appearance-system", "System", Mode::System),
            ("appearance-light", "Light", Mode::Light),
            ("appearance-dark", "Dark", Mode::Dark),
        ];
        let bar = row()
            .h(px(42.))
            .flex_shrink_0()
            .pb(px(12.))
            .children(modes.into_iter().map(|(id, name, mode)| {
                button(id, name)
                    .small()
                    .selected(state.prefs.mode == mode)
                    .when(state.loading, |b| b.off("Loading appearance settings."))
                    .acts_on(id)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.appearance.prefs.mode = mode;
                        s.apply_appearance(cx);
                    }))
            }))
            .child(if state.expanded() {
                button("theme-back", "Project colors")
                    .ml_auto()
                    .small()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.appearance.close();
                        s.page_scroll.set_offset(Point::default());
                        s.focus_page(w, cx);
                        cx.notify();
                    }))
            } else {
                button("appearance-themes", "Themes & fonts")
                    .ml_auto()
                    .small()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|s, _, w, cx| s.open_themes(w, cx)))
            });
        let bar = if state.undo.is_some() && state.writing.is_none() {
            column().child(self.theme_undo_bar(cx)).child(bar)
        } else {
            bar
        };
        if !state.expanded()
            && let Some(issue) = state.problem
        {
            return column()
                .child(bar)
                .child(appearance_warning(issue).pb(px(8.)));
        }
        bar
    }

    pub(super) fn appearance_panel(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let state = &self.appearance;
        if state.loading {
            return column()
                .child(self.appearance_bar(cx))
                .child(hint("Loading appearance settings…"));
        }
        let mut body = column()
            .when_some(state.problem, |d, issue| d.child(appearance_warning(issue)))
            .when_some(state.notice, |d, notice| {
                d.child(hint(notice).debug_selector(|| "theme-notice".into()))
            });
        match &state.view {
            View::Review(review) => return review.view(&state.prefs, cx),
            View::Edit(editor) => return body.child(editor.view(cx)),
            View::Fonts {
                kind,
                search,
                families,
            } => {
                return body.child(font_picker(*kind, search, families.as_deref(), cx));
            }
            View::Remove(name) => {
                return body
                    .child(format!("Remove “{name}” from this device?"))
                    .child(hint(
                        "Any appearance that used this theme will return to Globe colors.",
                    ))
                    .child(
                        row().child(cancel(cx)).child(
                            button("theme-confirm-remove", "Remove theme")
                                .danger()
                                .acts_on(name.clone())
                                .on_click(cx.listener(|s, name: &String, w, cx| {
                                    s.appearance.prefs.remove(name);
                                    s.apply_appearance(cx);
                                    s.open_themes(w, cx);
                                })),
                        ),
                    );
            }
            _ => {}
        }
        body = body
            .child(self.appearance_bar(cx))
            .child(
                row()
                    .flex_wrap()
                    .child(
                        button("theme-create", "Create theme")
                            .small()
                            .main()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, w, cx| {
                                let mut design = s.active_design();
                                design.name.clear();
                                design.alternate = None;
                                s.edit_theme(design, None, w, cx);
                            })),
                    )
                    .child(
                        button("theme-import", "Import…")
                            .small()
                            .when(state.dialog.is_some(), |b| {
                                b.off("Finish the current file selection.")
                            })
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, w, cx| s.import_theme(w, cx))),
                    )
                    .child(
                        button("theme-export", "Export…")
                            .small()
                            .tip("Save the active theme as T3 Code JSON")
                            .when(state.dialog.is_some(), |b| {
                                b.off("Finish the current file selection.")
                            })
                            .acts_on(Serial(state.revision))
                            .on_click(cx.listener(|s, _, _, cx| s.export_theme(cx))),
                    ),
            )
            .child(hint(
                "Choose a theme for each appearance. System follows this device.",
            ));
        for (i, design) in state.prefs.custom.iter().enumerate() {
            let name = &design.name;
            let index = BUILT_INS.len() + i;
            let mut entry = row().child(div().flex_1().min_w_0().truncate().child(name.clone()));
            for tone in [Tone::Light, Tone::Dark] {
                if let Some(colors) = design.for_tone(tone) {
                    entry = entry.child(self.theme_choice(index, name, tone, colors, cx));
                }
            }
            body = body.child(
                column().py(px(5.)).child(entry).child(
                    row()
                        .child(
                            button(("theme-edit", i), "Edit")
                                .small()
                                .name(format!("Edit {name}"))
                                .acts_on(name.clone())
                                .on_click(cx.listener(|s, name: &String, w, cx| {
                                    if let Some(item) =
                                        s.appearance.prefs.custom.iter().find(|d| d.name == *name)
                                    {
                                        s.edit_theme(item.clone(), Some(name.clone()), w, cx);
                                    }
                                })),
                        )
                        .child(
                            button(("theme-remove", i), "Remove")
                                .small()
                                .quiet()
                                .name(format!("Remove {name}"))
                                .acts_on(name.clone())
                                .on_click(cx.listener(|s, name: &String, w, cx| {
                                    s.appearance.view = View::Remove(name.clone());
                                    s.appearance.notice = None;
                                    s.page_scroll.set_offset(Point::default());
                                    w.focus(&s.focus, cx);
                                    cx.notify();
                                })),
                        ),
                ),
            );
        }
        for (index, (name, light, dark)) in BUILT_INS.into_iter().enumerate() {
            body = body.child(
                row()
                    .py(px(if compact { 5. } else { 8. }))
                    .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(name))
                    .child(self.theme_choice(index, name, Tone::Light, light, cx))
                    .child(self.theme_choice(index, name, Tone::Dark, dark, cx)),
            );
        }
        body.child(self.text_size_row(cx))
            .child(self.typeface_row(Typeface::Text, cx))
            .child(self.typeface_row(Typeface::Code, cx))
            .child(ui::reading(
                column()
                    .mt(px(8.))
                    .rounded(px(8.))
                    .p(px(12.))
                    .bg(ui::SUNKEN)
                    .child(
                        div()
                            .text_size(ui::pt(14.))
                            .child("Your thread at this size"),
                    )
                    .child(
                        div()
                            .text_size(ui::pt(13.))
                            .font_family(ui::code(cx))
                            .text_color(ui::CODE_WORD)
                            .child("let n = 42;"),
                    ),
            ))
    }

    fn theme_choice(
        &self,
        index: usize,
        name: &str,
        tone: Tone,
        colors: Colors,
        cx: &Context<Self>,
    ) -> ui::Button {
        let label = match tone {
            Tone::Light => "Light",
            Tone::Dark => "Dark",
        };
        let selected = self.appearance.prefs.selected(tone) == name;
        let accent = colors
            .accent
            .map(|c| rgb(c.0))
            .unwrap_or_else(|| self.spaces[self.active].project.theme.accent(tone));
        button(
            format!("theme-{}-{index}", tone.key()),
            format!("{name} · {label}"),
        )
        .selected(selected)
        .small()
        .w(px(102.))
        .h(px(32.))
        .gap(px(7.))
        .bg(rgb(colors.canvas.0))
        .text_color(if tone == Tone::Light {
            rgb(0x15151a)
        } else {
            rgb(0xf7f7fa)
        })
        .border_2()
        .border_color(if selected { ui::ACCENT } else { ui::BORDER })
        .child(div().size(px(11.)).rounded_full().bg(accent))
        .child(label)
        .when(selected, |b| b.child("✓"))
        .acts_on(name.to_owned())
        .on_click(cx.listener(move |s, name: &String, _, cx| {
            s.appearance.prefs.select(tone, name);
            s.apply_appearance(cx);
        }))
    }
}

impl Shell {
    fn typeface_row(&self, kind: Typeface, cx: &Context<Self>) -> Div {
        let (key, title, choice, current) = match kind {
            Typeface::Text => (
                "text",
                "Text font",
                &self.appearance.prefs.text_font,
                ui::text_font(cx),
            ),
            Typeface::Code => (
                "code",
                "Code font",
                &self.appearance.prefs.code_font,
                ui::code(cx),
            ),
        };
        let name = choice.clone().unwrap_or_else(|| match kind {
            Typeface::Text => "System".to_owned(),
            Typeface::Code => "System monospace".to_owned(),
        });
        row()
            .border_t_1()
            .border_color(ui::BORDER)
            .pt(px(10.))
            .pb(px(4.))
            .child(div().w(px(86.)).child(title))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(current)
                    .child(name),
            )
            .when_some(choice.clone(), |row, family| {
                row.child(
                    button(format!("theme-{key}-reset"), "Reset")
                        .name(format!("Reset {title}"))
                        .small()
                        .quiet()
                        .acts_on(family)
                        .on_click(cx.listener(move |s, _, _, cx| s.choose_font(kind, None, cx))),
                )
            })
            .child(
                button(format!("theme-{key}-font"), "Choose…")
                    .small()
                    .name(format!("Choose {title}"))
                    .acts_on(key)
                    .on_click(cx.listener(move |s, _, w, cx| s.pick_font(kind, w, cx))),
            )
    }

    fn pick_font(&mut self, kind: Typeface, w: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| InputState::new(w, cx).placeholder("Find an installed font"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        search.focus_handle(cx).focus(w, cx);
        self.appearance.view = View::Fonts {
            kind,
            search: search.clone(),
            families: None,
        };
        self.appearance.notice = None;
        self.page_scroll.set_offset(Point::default());
        let text = cx.text_system().clone();
        let load = cx.background_spawn(async move {
            let mut names = text.all_font_names();
            names.retain(|name| {
                if name.is_empty() || name.starts_with('.') {
                    return false;
                }
                if kind == Typeface::Text {
                    return true;
                }
                let font = text.resolve_font(&font(name.clone()));
                let width = |ch| text.advance(font, px(16.), ch).ok().map(|size| size.width);
                let wide = width('W');
                wide.is_some() && wide == width('i') && wide == width('0')
            });
            names
        });
        cx.spawn(async move |shell, cx| {
            let names = load.await;
            let _ = shell.update(cx, |s, cx| {
                if let View::Fonts {
                    search: active,
                    families,
                    ..
                } = &mut s.appearance.view
                    && *active == search
                {
                    *families = Some(names);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_font(&mut self, kind: Typeface, family: Option<String>, cx: &mut Context<Self>) {
        match kind {
            Typeface::Text => self.appearance.prefs.text_font = family,
            Typeface::Code => self.appearance.prefs.code_font = family,
        }
        self.apply_appearance(cx);
    }
}

fn font_picker(
    kind: Typeface,
    search: &Entity<InputState>,
    families: Option<&[String]>,
    cx: &Context<Shell>,
) -> Div {
    let title = if kind == Typeface::Text {
        "Text font"
    } else {
        "Monospaced code font"
    };
    let body = column()
        .child(row().justify_between().child(title).child(cancel(cx)))
        .child(
            Input::new(search)
                .aria_label("Search installed fonts")
                .w_full(),
        );
    let Some(names) = families else {
        return body.child(hint("Loading installed fonts…"));
    };
    let query = search.read(cx).value().trim().to_lowercase();
    let mut matches = names
        .iter()
        .filter(|name| name.to_lowercase().contains(&query))
        .peekable();
    if matches.peek().is_none() {
        return body.child(hint("No matching installed fonts."));
    }
    let entries = matches.by_ref().take(24).enumerate().map(|(i, name)| {
        button(("theme-font", i), name.clone())
            .w_full()
            .quiet()
            .justify_start()
            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
            .child(div().font_family(name.clone()).child("Aa 0123"))
            .acts_on(name.clone())
            .on_click(cx.listener(move |s, name: &String, w, cx| {
                s.choose_font(kind, Some(name.clone()), cx);
                s.open_themes(w, cx);
            }))
    });
    body.children(entries).when(matches.next().is_some(), |b| {
        b.child(hint("Type more of the name to narrow the list."))
    })
}

fn cancel(cx: &Context<Shell>) -> ui::Button {
    button("theme-cancel", "Cancel")
        .quiet()
        .acts_on(Fixed)
        .on_click(cx.listener(|s, _, w, cx| s.open_themes(w, cx)))
}

impl Shell {
    fn active_design(&self) -> Design {
        let state = &self.appearance;
        let appearance = state.prefs.mode.resolve(state.system);
        let name = state.prefs.selected(appearance);
        let mut colors = state.prefs.current(state.system);
        let mut alternate = state
            .prefs
            .custom
            .iter()
            .find(|c| c.name == name)
            .and_then(|c| c.for_tone(appearance.other()));
        let mut label = name.to_owned();
        if let Some((_, light, dark)) = BUILT_INS.iter().find(|(n, _, _)| name == *n) {
            label = format!("{name} copy");
            alternate = Some(if appearance == Tone::Light {
                *dark
            } else {
                *light
            });
            if colors.accent.is_none() {
                colors.accent = Some(Color(u32::from(Rgba::from(ui::ACCENT)) >> 8));
                alternate = None;
            }
        }
        Design {
            id: None,
            name: label,
            appearance,
            colors,
            alternate,
        }
    }

    fn edit_theme(
        &mut self,
        mut source: Design,
        original: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.appearance.prefs.mode.resolve(self.appearance.system);
        if source.appearance != current
            && let Some(other) = source.alternate.as_mut()
        {
            std::mem::swap(other, &mut source.colors);
            source.appearance = current;
        }
        let mut input = |placeholder: &'static str, value: String| {
            let field = cx.new(|cx| {
                let mut input = InputState::new(w, cx).placeholder(placeholder);
                input.set_value(value, w, cx);
                input
            });
            cx.subscribe(&field, |s, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    s.appearance.notice = None;
                    cx.notify();
                }
            })
            .detach();
            field
        };
        let value = |color: Option<Color>| color.map(String::from).unwrap_or_default();
        let editor = Editor {
            name: input("Theme name", source.name.clone()),
            canvas: input("#1a1b26", source.colors.canvas.into()),
            accent: input("Project color", value(source.colors.accent)),
            text: input("Automatic", value(source.colors.text)),
            more: false,
            muted: input("Automatic", value(source.colors.text_muted)),
            sidebar: input("Automatic", value(source.colors.sidebar)),
            raised: input("Automatic", value(source.colors.surface_raised)),
            message: input("Automatic", value(source.colors.message_surface)),
            code: input("Automatic", value(source.colors.code_background)),
            source,
            original,
        };
        editor.name.focus_handle(cx).focus(w, cx);
        self.appearance.view = View::Edit(Box::new(editor));
        self.appearance.notice = None;
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn save_theme(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.appearance;
        let View::Edit(editor) = &state.view else {
            return;
        };
        let result = editor.value(cx).and_then(|design| {
            let name = design.name.clone();
            let tone = design.appearance;
            state.prefs.install(design, editor.original.as_deref())?;
            state.prefs.select(tone, &name);
            Ok(())
        });
        if let Err(error) = result {
            state.notice = Some(error);
            self.page_scroll.set_offset(Point::default());
            cx.notify();
            return;
        }
        self.apply_appearance(cx);
        self.open_themes(w, cx);
    }

    fn import_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import theme".into()),
        });
        self.appearance.dialog = Some(cx.spawn_in(window, async move |shell, cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => Some(
                    cx.background_spawn(
                        async move { crate::theme::appearance::read_design(&paths[0]) },
                    )
                    .await,
                ),
                Ok(Err(_)) => Some(Err("Couldn’t open the file picker.")),
                _ => None,
            };
            let _ = shell.update_in(cx, |s, w, cx| {
                s.appearance.dialog = None;
                if matches!(s.appearance.view, View::Themes) {
                    match result {
                        Some(Ok(design)) => s.edit_theme(design, None, w, cx),
                        Some(Err(error)) => s.appearance.notice = Some(error),
                        None => {}
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn export_theme(&mut self, cx: &mut Context<Self>) {
        let design = self.active_design();
        let dir = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some("globe-theme.json"));
        self.appearance.dialog = Some(cx.spawn(async move |shell, cx| {
            let notice = match picked.await {
                Ok(Ok(Some(path))) => {
                    let saved = cx
                        .background_spawn(async move { design.write_new(&path) })
                        .await;
                    Some(match saved {
                        Ok(()) => "Saved the theme as T3 Code JSON.",
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            "That file exists. Choose a new name."
                        }
                        Err(_) => "Couldn’t export the theme. Choose a writable folder.",
                    })
                }
                Ok(Err(_)) => Some("Couldn’t open the file picker."),
                _ => None,
            };
            let _ = shell.update(cx, |s, cx| {
                s.appearance.dialog = None;
                s.appearance.notice = notice;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Editor {
    fn value(&self, cx: &App) -> Result<Design, &'static str> {
        let mut design = self.source.clone();
        design.name = self.name.read(cx).value().trim().to_owned();
        let optional = |input: &Entity<InputState>| {
            let value = input.read(cx).value();
            if value.trim().is_empty() {
                Ok(None)
            } else {
                Color::parse(&value).map(Some)
            }
        };
        design.colors.canvas = Color::parse(&self.canvas.read(cx).value())?;
        design.colors.accent = optional(&self.accent)?;
        design.colors.text = optional(&self.text)?;
        design.colors.text_muted = optional(&self.muted)?;
        design.colors.sidebar = optional(&self.sidebar)?;
        design.colors.surface_raised = optional(&self.raised)?;
        design.colors.message_surface = optional(&self.message)?;
        design.colors.code_background = optional(&self.code)?;
        Ok(design)
    }

    fn view(&self, cx: &Context<Shell>) -> Div {
        let field = |name: &'static str, input: &Entity<InputState>| {
            row().child(div().w(px(92.)).child(name)).child(
                div()
                    .debug_selector(move || format!("theme-editor-{}", name.to_ascii_lowercase()))
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(input).aria_label(name).w_full()),
            )
        };
        let tone = self.source.appearance;
        let preview = self
            .value(cx)
            .map(|d| d.colors)
            .unwrap_or(self.source.colors);
        let importing = self.original.is_none() && !self.source.name.is_empty();
        let title = match (self.original.is_some(), importing) {
            (true, _) => "Edit",
            (_, true) => "Review",
            _ => "Create",
        };
        let example = palette_sample(tone, preview, self.more, cx);
        let more = button(
            "theme-more",
            if self.more {
                "Fewer colors"
            } else {
                "More colors"
            },
        )
        .small()
        .acts_on(self.name.entity_id())
        .on_click(cx.listener(|s, _, _, cx| {
            if let View::Edit(editor) = &mut s.appearance.view {
                editor.more = !editor.more;
                cx.notify();
            }
        }));
        column()
            .gap(px(10.))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{title} a {} theme", tone.key())),
                    )
                    .child(more),
            )
            .child(example)
            .child(field("Name", &self.name))
            .child(field("Canvas", &self.canvas))
            .child(field("Accent", &self.accent))
            .child(field("Text", &self.text))
            .when(self.more, |body| {
                body.child(field("Muted text", &self.muted))
                    .child(field("Sidebar", &self.sidebar))
                    .child(field("Composer", &self.raised))
                    .child(field("Messages", &self.message))
                    .child(field("Code panel", &self.code))
            })
            .child(hint(
                "Use hex colors. Globe adjusts low contrast for readability.",
            ))
            .when(importing, |body| {
                body.child(hint(
                    "Only supported colors are imported. CSS and external resources are ignored.",
                ))
            })
            .child(
                row().justify_end().child(cancel(cx)).child(
                    button("theme-save", "Save theme")
                        .main()
                        .acts_on(self.name.entity_id())
                        .on_click(cx.listener(|s, _, w, cx| s.save_theme(w, cx))),
                ),
            )
    }
}

fn palette_sample(tone: Tone, colors: Colors, more: bool, cx: &Context<Shell>) -> Div {
    let paint = ui::preview_palette(tone, colors);
    div()
        .flex()
        .w_full()
        .overflow_hidden()
        .rounded(px(10.))
        .bg(paint.get(ColorRole::Card))
        .border_1()
        .border_color(ui::BORDER)
        .child(
            column()
                .w(px(107.))
                .p(px(12.))
                .bg(paint.get(ColorRole::Sidebar))
                .text_color(paint.get(ColorRole::SideMuted))
                .child("Project")
                .child(div().text_color(paint.accent).child("Threads")),
        )
        .child(
            column()
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(paint.get(ColorRole::Strong))
                        .child("Your workspace"),
                )
                .when(more, |body| {
                    body.child(
                        div()
                            .rounded(px(5.))
                            .px(px(6.))
                            .bg(paint.get(ColorRole::Bubble))
                            .text_color(paint.get(ColorRole::Text))
                            .child("Your message"),
                    )
                    .child(
                        div()
                            .rounded(px(5.))
                            .px(px(6.))
                            .bg(paint.get(ColorRole::Raised))
                            .text_color(paint.get(ColorRole::Muted))
                            .child("Write a reply…"),
                    )
                })
                .child(
                    div()
                        .rounded(px(5.))
                        .px(px(6.))
                        .bg(paint.get(ColorRole::Sunken))
                        .font_family(ui::code(cx))
                        .text_color(paint.get(ColorRole::CodeWord))
                        .child("let n = 42;"),
                ),
        )
}

fn row() -> Div {
    div().w_full().flex().items_center().gap(px(6.))
}

fn column() -> Div {
    div().w_full().flex().flex_col().gap(px(6.))
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(ui::MUTED)
        .child(text.into())
}

fn appearance_warning(issue: &'static str) -> Div {
    hint(issue)
        .debug_selector(|| "appearance-warning".into())
        .text_color(ui::WARNING)
}

#[cfg(test)]
mod tests {
    use crate::{
        shell::tests::{click, setup},
        ui,
    };
    use gpui::{Rgba, TestAppContext, px, rgb, size};
    use gpui_component::ActiveTheme;

    #[gpui::test]
    fn importing_previews_without_switching_and_removal_restores_project_appearance(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx) = setup(cx);
        let dir = tempfile::tempdir().unwrap();
        shell.update(cx, |s, _| {
            s.preferences = Some(dir.path().join("spaces.json"))
        });
        let path = dir.path().join("import.json");
        let export = dir.path().join("export.json");
        std::fs::write(
            &path,
            br##"{"name":"Ink","appearance":"dark","canvas":"#0a1320","accent":"#abcdef"}"##,
        )
        .unwrap();
        cx.simulate_resize(size(px(1200.), px(910.)));
        cx.run_until_parked();
        click(cx, "settings");
        click(cx, "appearance-themes");
        let before = Rgba::from(ui::CARD);
        click(cx, "theme-import");
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        assert_eq!(Rgba::from(ui::CARD), before);
        click(cx, "theme-save");
        cx.run_until_parked();
        assert_eq!(Rgba::from(ui::CARD), rgb(0x0a1320));
        assert_eq!(Rgba::from(ui::ACCENT), rgb(0xabcdef));
        click(cx, "theme-export");
        cx.simulate_new_path_selection(|_| Some(export.clone()));
        cx.run_until_parked();
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&export).unwrap()).unwrap();
        assert_eq!(file["name"], "Ink");
        assert_eq!(file["colors"]["canvas"], "#0a1320");
        click(cx, "theme-remove-0");
        click(cx, "theme-confirm-remove");
        cx.run_until_parked();
        assert_eq!(Rgba::from(ui::CARD), before);
        assert!(
            super::Preferences::read(&dir.path().join("appearance.json"))
                .unwrap()
                .custom
                .is_empty()
        );
    }

    #[gpui::test]
    fn picker_changes_the_window_without_changing_the_project(cx: &mut TestAppContext) {
        let (shell, cx) = setup(cx);
        let dir = tempfile::tempdir().unwrap();
        shell.update(cx, |s, _| {
            s.preferences = Some(dir.path().join("spaces.json"))
        });
        let original = shell.read_with(cx, |s, _| s.spaces[s.active].project.theme);
        cx.simulate_resize(size(px(720.), px(500.)));
        cx.run_until_parked();
        click(cx, "settings");
        click(cx, "appearance-light");
        assert_eq!(Rgba::from(ui::CARD), rgb(0xfcfcfc));
        assert!(!cx.update(|_, cx| cx.theme().is_dark()));
        click(cx, "appearance-themes");
        click(cx, "theme-dark-2");
        cx.run_until_parked();
        assert_eq!(Rgba::from(ui::CARD), rgb(0x1b2821));
        assert!(cx.update(|_, cx| cx.theme().is_dark()));
        assert_eq!(
            shell.read_with(cx, |s, _| s.spaces[s.active].project.theme),
            original
        );
        let saved = super::Preferences::read(&dir.path().join("appearance.json")).unwrap();
        assert_eq!(saved.selected(super::Tone::Dark), "Grove");
        click(cx, "theme-back");
        click(cx, "appearance-light");
        assert_eq!(Rgba::from(ui::CARD), rgb(0xfcfcfc));
        click(cx, "appearance-dark");
        assert_eq!(Rgba::from(ui::CARD), rgb(0x1b2821));
    }

    #[gpui::test]
    fn opening_a_fresh_profile_clears_a_previous_palette_and_protects_unreadable_settings(
        cx: &mut TestAppContext,
    ) {
        ui::set_palette(super::Tone::Light, super::BUILT_INS[2].1);
        let (shell, cx) = setup(cx);
        assert_eq!(Rgba::from(ui::CARD), rgb(0x0c0c0e));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("appearance.json");
        std::fs::write(&file, b"unfinished").unwrap();
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.preferences = Some(dir.path().join("spaces.json"));
                s.load_appearance(w, cx);
            })
        });
        cx.run_until_parked();
        click(cx, "settings");
        click(cx, "appearance-light");
        cx.run_until_parked();
        assert!(cx.debug_bounds("appearance-warning").is_some());
        assert_eq!(Rgba::from(ui::CARD), rgb(0xfcfcfc));
        assert_eq!(std::fs::read(&file).unwrap(), b"unfinished");
    }

    #[gpui::test]
    fn editing_a_palette_can_be_cancelled_or_saved_without_losing_the_original(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx) = setup(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("appearance.json");
        shell.update(cx, |s, _| {
            s.preferences = Some(dir.path().join("spaces.json"))
        });
        cx.simulate_resize(size(px(1200.), px(1030.)));
        cx.run_until_parked();
        click(cx, "settings");
        click(cx, "appearance-themes");
        click(cx, "theme-create");
        click(cx, "theme-save");
        assert!(cx.debug_bounds("theme-notice").is_some());
        cx.simulate_input("Harbor");
        click(cx, "theme-more");
        click(cx, "theme-editor-sidebar");
        cx.simulate_input("#141e37");
        click(cx, "theme-save");
        cx.run_until_parked();
        assert_eq!(Rgba::from(ui::SIDEBAR), rgb(0x141e37));
        click(cx, "theme-edit-0");
        cx.simulate_input(" changed");
        click(cx, "theme-cancel");
        cx.run_until_parked();
        let saved = super::Preferences::read(&path).unwrap();
        assert_eq!(saved.selected(super::Tone::Dark), "Harbor");
        assert_eq!(saved.custom.len(), 1);
        assert_eq!(saved.custom[0].colors.sidebar, Some(super::Color(0x141e37)));
    }
}
