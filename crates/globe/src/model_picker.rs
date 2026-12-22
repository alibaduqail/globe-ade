//! The picker emits a choice. Its caller owns the thread or space it applies to.
use crate::{
    accounts::Provider,
    models::{self, Model, OptionRow},
};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    Model(Model),
    Inherit,
    Cancel,
}

impl EventEmitter<Picked> for ModelPicker {}

pub(crate) struct ModelPicker {
    search: Entity<InputState>,
    selected: Model,
    inherited: Option<Model>,
    catalog: Vec<OptionRow>,
    rows: Vec<Row>,
    cursor: Option<usize>,
    scroll: UniformListScrollHandle,
    status: &'static str,
    error: Option<String>,
}

struct Row {
    title: String,
    group: String,
    pick: Picked,
    selector: String,
}

impl Row {
    fn listed(row: &OptionRow) -> Self {
        let model = &row.model;
        let selector = match (model.provider, model.id.as_deref(), &model.backend) {
            (Provider::Claude, None, None) => "model-claude".into(),
            (Provider::Codex, None, None) => "model-codex".into(),
            (Provider::Claude, Some(id @ ("opus" | "sonnet" | "haiku" | "fable")), None) => {
                format!("model-{id}")
            }
            _ => format!("model-option-{model:?}"),
        };
        Self {
            title: row.title.clone(),
            group: row.group.clone(),
            pick: Picked::Model(model.clone()),
            selector,
        }
    }

    fn custom(source: &OptionRow, id: &str) -> Self {
        let model = Model {
            id: Some(id.into()),
            ..source.model.clone()
        };
        let selector = match (model.provider, &model.backend) {
            (Provider::Claude, _) => "model-custom-claude".into(),
            (Provider::Codex, None) => "model-custom-codex".into(),
            (Provider::Codex, Some(key)) => format!("model-custom-codex-{key}"),
        };
        Self {
            title: format!("Use “{id}”"),
            group: source.group.clone(),
            pick: Picked::Model(model),
            selector,
        }
    }
}

impl ModelPicker {
    pub fn new(
        selected: Model,
        inherited: Option<Model>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search models or enter a model ID"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.error = None;
                this.filter(None, cx);
                cx.notify();
            }
        })
        .detach();

        let mut picker = Self {
            search,
            selected,
            inherited,
            catalog: models::builtins(),
            rows: Vec::new(),
            cursor: None,
            scroll: UniformListScrollHandle::new(),
            status: "",
            error: None,
        };
        picker.arrange(cx);
        if !cx.background_executor().is_test() {
            picker.status = "Loading more models…";
            cx.spawn(async move |this, cx| {
                let catalog = cx.background_spawn(async { models::catalog() }).await;
                let _ = this.update(cx, |this, cx| {
                    this.load(catalog, cx);
                    cx.notify();
                });
            })
            .detach();
        }
        picker
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }

    fn load(&mut self, catalog: Result<Vec<OptionRow>, String>, cx: &App) {
        if let Ok(rows) = catalog {
            self.catalog = rows;
            self.status = "";
            self.arrange(cx);
        } else {
            self.status = "Offline list · You can enter a model ID";
        }
    }

    fn arrange(&mut self, cx: &App) {
        // Keep a previously typed ID selectable even if discovery is offline.
        if !self.catalog.iter().any(|row| row.model == self.selected) {
            let model = self.selected.clone();
            self.catalog.push(OptionRow {
                efforts: vec![],
                is_default: false,
                title: model.id.clone().unwrap_or_else(|| "Default".into()),
                group: match &model.backend {
                    Some(name) => format!("{} · {name}", model.provider.name()),
                    None => model.provider.name().into(),
                },
                model,
            });
        }
        self.catalog.sort_by_key(|row| {
            if row.model.id.is_none() && row.model.backend.is_none() {
                0
            } else if row.model == self.selected {
                1
            } else {
                2
            }
        });
        // Arrival of a provider's models must not change what Enter selects.
        let cursor = self.cursor.map(|i| self.rows[i].pick.clone());
        self.filter(cursor, cx);
    }

    fn filter(&mut self, cursor: Option<Picked>, cx: &App) {
        let input = self.search.read(cx).value();
        let query = input.trim();
        let needle = query.to_lowercase();
        let mut rows = Vec::new();
        if query.is_empty()
            && let Some(model) = &self.inherited
        {
            rows.push(Row {
                title: "Use space default".into(),
                group: model.label(),
                pick: Picked::Inherit,
                selector: "model-inherit".into(),
            });
        }

        let mut providers: Vec<&OptionRow> = Vec::new();
        for row in &self.catalog {
            let model = &row.model;
            let matches = || {
                let id = model.id.as_deref().unwrap_or_default();
                let backend = model.backend.as_deref().unwrap_or_default();
                let text = format!("{} {} {id} {backend}", row.group, row.title).to_lowercase();
                needle.split_whitespace().all(|part| text.contains(part))
            };
            if query.is_empty() || matches() {
                rows.push(Row::listed(row));
            }
            if !query.is_empty()
                && !providers
                    .iter()
                    .any(|other| model.same_provider(&other.model))
            {
                providers.push(row);
            }
        }

        // Only an actual match starts highlighted. A new ID needs an explicit provider.
        let first = (!rows.is_empty()).then_some(0);
        for source in providers {
            let custom = Row::custom(source, query);
            if !rows.iter().any(|row| row.pick == custom.pick) {
                rows.push(custom);
            }
        }
        let preferred = cursor.unwrap_or_else(|| Picked::Model(self.selected.clone()));
        self.cursor = rows.iter().position(|row| row.pick == preferred).or(first);
        self.rows = rows;
        self.scroll
            .scroll_to_item(self.cursor.unwrap_or(0), ScrollStrategy::Nearest);
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let count = self.rows.len();
        if count == 0 {
            return;
        }
        let index = if forward {
            self.cursor.map_or(0, |i| (i + 1) % count)
        } else {
            self.cursor.unwrap_or(0).checked_sub(1).unwrap_or(count - 1)
        };
        self.cursor = Some(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn choose(&mut self, pick: Picked, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if let Picked::Model(model) = &pick
            && let Err(error) = model.validate()
        {
            self.error = Some(error);
            cx.notify();
            return;
        }
        cx.emit(pick);
    }

    fn item(&self, i: usize, picker: Entity<Self>) -> Stateful<Div> {
        let row = &self.rows[i];
        let current = matches!(&row.pick, Picked::Model(m) if m == &self.selected);
        let pick = row.pick.clone();
        div()
            .id(row.selector.clone())
            .debug_selector(|| row.selector.clone())
            .role(Role::ListBoxOption)
            .aria_label(format!("{} · {}", row.title, row.group))
            .aria_selected(current)
            .w_full()
            .h(px(32.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(9.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(self.cursor == Some(i), |el| el.bg(rgb(0x443c5d)))
            .hover(|el| el.bg(rgb(0x51476f)))
            .child(
                div()
                    .w(px(13.))
                    .flex_shrink_0()
                    .text_color(rgb(0xcebbff))
                    .child(if current { "✓" } else { "" }),
            )
            .child(div().flex_1().min_w_0().truncate().child(row.title.clone()))
            .child(
                div()
                    .max_w(relative(0.46))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(0xc3bed3))
                    .child(row.group.clone()),
            )
            .on_click(move |_, _, cx| picker.update(cx, |this, cx| this.choose(pick.clone(), cx)))
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = cx.entity();
        let rows = uniform_list("model-options", self.rows.len(), move |range, _, cx| {
            let this = picker.read(cx);
            range.map(|i| this.item(i, picker.clone())).collect()
        })
        .track_scroll(&self.scroll)
        .size_full();
        let hint = match &self.error {
            Some(error) => error.as_str(),
            None if self.cursor.is_none() => "Choose a provider for this model ID",
            None if !self.status.is_empty() => self.status,
            None => "↑ ↓  Navigate     ↵  Select     Esc  Cancel",
        };
        div()
            .id("model-picker")
            .debug_selector(|| "model-picker".into())
            .occlude()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(7.))
            .p(px(10.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgba(0xffffff23))
            .bg(rgb(0x24242d))
            .shadow_lg()
            .text_color(rgb(0xf4f0fd))
            .text_size(px(13.))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &OutdentInline, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| this.choose(Picked::Cancel, cx)))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                if let Some(i) = this.cursor {
                    this.choose(this.rows[i].pick.clone(), cx);
                }
            }))
            .on_key_down(|e: &KeyDownEvent, _, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "escape") {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .debug_selector(|| "model-search".into())
                            .flex_1()
                            .min_w_0()
                            .child(
                                Input::new(&self.search)
                                    .cleanable(true)
                                    .aria_label("Search models or enter a model ID"),
                            ),
                    )
                    .child(
                        div()
                            .id("model-cancel")
                            .debug_selector(|| "model-cancel".into())
                            .role(Role::Button)
                            .aria_label("Cancel model selection")
                            .cursor_pointer()
                            .rounded(px(6.))
                            .p(px(6.))
                            .hover(|el| el.bg(rgba(0xffffff16)))
                            .child("Cancel")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.choose(Picked::Cancel, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("model-results")
                    .role(Role::ListBox)
                    .aria_label("Models")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(rows),
            )
            .child(
                div()
                    .px(px(5.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(0xbab5ca))
                    .when(self.error.is_some(), |el| {
                        el.debug_selector(|| "model-error".into())
                            .text_color(rgb(0xffafa8))
                    })
                    .child(hint.to_string()),
            )
    }
}

#[cfg(test)]
mod tests;
