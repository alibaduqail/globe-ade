//! Only the local preferences folder can opt in to text generation.
mod requests;
#[cfg(test)]
mod tests;
mod view;

use super::Shell;
use crate::{
    press::Fixed,
    ui::{self, button},
};
use globe_engine::generation::{Config, Generator, Provider, Purpose};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::path::{Path, PathBuf};

pub(crate) use requests::{branch_suggestion, commit_suggestion, title_for};

#[derive(Clone)]
struct Active {
    root: PathBuf,
    config: Config,
}

impl Global for Active {}

#[derive(Default)]
pub(super) struct Generation {
    config: Config,
    loaded: bool,
    pending: Option<Task<()>>,
    editor: Option<Editor>,
    remove: Option<String>,
    error: Option<&'static str>,
    notice: Option<&'static str>,
}

struct Editor {
    original: Option<String>,
    provider: Provider,
    name: Entity<InputState>,
    model: Entity<InputState>,
    url: Entity<InputState>,
    key: Entity<InputState>,
    choices: Vec<String>,
}

impl Editor {
    fn value(&self, cx: &App) -> Generator {
        Generator {
            provider: self.provider,
            base_url: self.url.read(cx).value().trim().to_owned(),
            key_env: self.key.read(cx).value().trim().to_owned(),
            model: self.model.read(cx).value().trim().to_owned(),
        }
    }
}

impl Shell {
    pub(super) fn load_generation(&mut self, cx: &mut Context<Self>) {
        if self.preferences.is_some() {
            self.sync_generators(None, cx);
        }
    }

    pub(super) fn open_generation(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.generation.editor.is_none() {
            self.sync_generators(None, cx);
        }
    }

    fn sync_generators(&mut self, change: Option<Config>, cx: &mut Context<Self>) {
        let state = &mut self.generation;
        if state.pending.is_some() {
            return;
        }
        let Some(root) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            state.error = Some("Open a local Globe profile to configure text generators.");
            cx.notify();
            return;
        };
        let expected = state.config.clone();
        let writing = change.is_some();
        state.error = None;
        state.notice = None;
        state.remove = None;
        if writing {
            cx.set_global(Active {
                root: root.clone(),
                config: Config::default(),
            });
        }
        let job = cx.background_spawn(async move {
            let mut config = Config::read(&root)?;
            if let Some(change) = change {
                if expected != config {
                    return Err("Text generators changed in another window. Reload before saving.");
                }
                change.write(&root)?;
                config = change;
            }
            Ok(Active { root, config })
        });
        state.pending = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.generation;
                state.pending = None;
                match result {
                    Ok(active) => {
                        state.config = active.config.clone();
                        state.loaded = true;
                        state.editor = None;
                        cx.set_global(active);
                    }
                    Err(why) => {
                        state.error = Some(why);
                        state.loaded = false;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn edit_generator(
        &mut self,
        original: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.generation;
        if state.pending.is_some() || !state.loaded {
            return;
        }
        let saved = original
            .as_ref()
            .and_then(|name| state.config.generators.get(name));
        let provider = saved
            .map(|entry| entry.provider)
            .unwrap_or(Provider::OpenAi);
        let mut field = |placeholder: &'static str, value: &str, reset: bool| {
            let input = cx.new(|cx| {
                let mut field = InputState::new(window, cx).placeholder(placeholder);
                field.set_value(value.to_owned(), window, cx);
                field
            });
            cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    if reset && let Some(editor) = this.generation.editor.as_mut() {
                        editor.choices.clear();
                    }
                    this.generation.error = None;
                    this.generation.notice = None;
                    cx.notify();
                }
            })
            .detach();
            input
        };
        let name = field("Name", original.as_deref().unwrap_or(""), false);
        let key = field(
            "Environment variable",
            saved
                .map(|g| g.key_env.as_str())
                .unwrap_or(provider.variable()),
            true,
        );
        let model = field("Model ID", saved.map_or("", |g| g.model.as_str()), false);
        let url = field(
            "http://localhost:11434/v1",
            saved.map_or("", |g| g.base_url.as_str()),
            true,
        );
        name.focus_handle(cx).focus(window, cx);
        state.editor = Some(Editor {
            original,
            provider,
            name,
            key,
            model,
            url,
            choices: vec![],
        });
        state.remove = None;
        state.error = None;
        state.notice = None;
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn choose_provider(&mut self, provider: Provider, window: &mut Window, cx: &mut Context<Self>) {
        if self.generation.pending.is_some() {
            return;
        }
        let Some(editor) = self.generation.editor.as_mut() else {
            return;
        };
        if editor.provider == provider {
            return;
        }
        editor.provider = provider;
        editor.choices.clear();
        for (field, value) in [
            (&editor.key, provider.variable()),
            (&editor.model, ""),
            (&editor.url, ""),
        ] {
            field.update(cx, |field, cx| field.set_value(value, window, cx));
        }
        self.generation.error = None;
        self.generation.notice = None;
        cx.notify();
    }

    fn save_generator(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.generation.editor else {
            return;
        };
        let mut config = self.generation.config.clone();
        let name = editor.name.read(cx).value();
        match config.save_as(editor.original.as_deref(), name.trim(), editor.value(cx)) {
            Err(why) => {
                self.generation.error = Some(why);
                cx.notify();
            }
            Ok(()) => self.sync_generators(Some(config), cx),
        }
    }

    fn check_generator(&mut self, models: bool, cx: &mut Context<Self>) {
        let state = &mut self.generation;
        if state.pending.is_some() {
            return;
        }
        let Some(editor) = &state.editor else {
            return;
        };
        let generator = editor.value(cx);
        if let Err(why) = generator.validate(models) {
            state.error = Some(why);
            cx.notify();
            return;
        }
        state.error = None;
        state.notice = None;
        if models && let Some(account) = generator.provider.account() {
            let ids: Vec<String> = cx
                .global::<crate::models::Catalog>()
                .groups()
                .iter()
                .filter(|g| {
                    g.provider == account && matches!(g.backend.as_deref(), None | Some("openai"))
                })
                .flat_map(|group| group.entries.iter().map(|m| m.id.clone()))
                .collect();
            if ids.is_empty() {
                state.error =
                    Some("No matching models yet. Refresh Accounts or enter the model ID.");
            }
            if let Some(editor) = state.editor.as_mut() {
                editor.choices = ids;
            }
            cx.notify();
            return;
        }
        let check = generator.clone();
        let job = cx.background_spawn(async move {
            if models {
                check.models().map(Some)
            } else {
                check.generate(Purpose::Test, "").map(|_| None)
            }
        });
        state.pending = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.generation;
                state.pending = None;
                if let Some(editor) = state.editor.as_mut()
                    && editor.value(cx) == generator
                {
                    match result {
                        Err(why) => state.error = Some(why),
                        Ok(Some(ids)) => editor.choices = ids,
                        Ok(None) => state.notice = Some("The model replied successfully."),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn choose_generator(&mut self, name: &str, title: bool, cx: &mut Context<Self>) {
        let mut updated = self.generation.config.clone();
        if !updated.generators.contains_key(name) {
            return;
        }
        let selected = if title {
            &mut updated.titles
        } else {
            &mut updated.git
        };
        *selected = (selected.as_deref() != Some(name)).then(|| name.into());
        self.sync_generators(Some(updated), cx);
    }
}

fn column() -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(9.))
        .text_size(px(13.))
}

fn row() -> Div {
    div().flex().items_center().flex_wrap().gap(px(8.))
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(ui::MUTED)
        .line_height(px(18.))
        .child(text.into())
}
