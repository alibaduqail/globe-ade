use super::{ModelPicker, Picked};
use crate::{
    accounts::Provider,
    models::{self, Model, OptionRow},
};
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    ParentElement, Render, Styled, TestAppContext, VisualTestContext, Window, div, px, size,
};
use gpui_component::{
    Root,
    input::{Enter, Escape},
};

struct Host(Entity<ModelPicker>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .on_action(|_: &Enter, _, _| panic!("submitted the parent form"))
            .on_action(|_: &Escape, _, _| panic!("closed settings"))
            .on_key_down(|e: &KeyDownEvent, _, _| {
                assert!(!matches!(e.keystroke.key.as_str(), "enter" | "escape"))
            })
            .child(self.0.clone())
    }
}

fn open(
    cx: &mut TestAppContext,
    inherited: Option<Model>,
) -> (Entity<ModelPicker>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (root, cx) = cx.add_window_view(move |window, cx| {
        let picker = cx.new(|cx| ModelPicker::new(Model::default(), inherited, window, cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let host = cx.new(|_| Host(picker));
        Root::new(host, window, cx)
    });
    let picker = root.read_with(cx, |root, cx| {
        root.view()
            .clone()
            .downcast::<Host>()
            .unwrap()
            .read(cx)
            .0
            .clone()
    });
    cx.simulate_resize(size(px(355.), px(270.)));
    cx.run_until_parked();
    (picker, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    let panel = cx.debug_bounds("model-picker").unwrap();
    assert!(
        panel.contains(&bounds.center()),
        "{selector} outside picker"
    );
    cx.simulate_click(bounds.center(), Modifiers::default());
}

fn codex() -> Model {
    Model {
        provider: Provider::Codex,
        ..Model::default()
    }
}

#[gpui::test]
fn composer_can_switch_providers_or_return_to_the_space_default(cx: &mut TestAppContext) {
    let (picker, cx) = open(cx, Some(codex()));
    assert_eq!(
        cx.debug_bounds("model-picker").unwrap().size,
        size(px(355.), px(270.))
    );
    let search = cx.debug_bounds("model-search").unwrap();
    assert!(search.right() <= cx.debug_bounds("model-cancel").unwrap().left());
    assert!(search.bottom() <= cx.debug_bounds("model-inherit").unwrap().top());
    let mut events = cx.events(&picker);
    click(cx, "model-codex");
    assert_eq!(events.try_recv().unwrap(), Picked::Model(codex()));
    click(cx, "model-claude");
    assert_eq!(events.try_recv().unwrap(), Picked::Model(Model::default()));
    click(cx, "model-inherit");
    assert_eq!(events.try_recv().unwrap(), Picked::Inherit);
    click(cx, "model-cancel");
    assert_eq!(events.try_recv().unwrap(), Picked::Cancel);
    assert!(events.try_recv().is_err());
}

#[gpui::test]
fn settings_filters_and_navigates_without_submitting_the_form(cx: &mut TestAppContext) {
    let (picker, cx) = open(cx, None);
    let mut events = cx.events(&picker);
    assert!(cx.debug_bounds("model-inherit").is_none());
    cx.simulate_keystrokes("down enter");
    assert_eq!(events.try_recv().unwrap(), Picked::Model(codex()));
    cx.simulate_input("Claude SoNn");
    assert!(cx.debug_bounds("model-sonnet").is_some());
    assert!(cx.debug_bounds("model-codex").is_none());
    cx.simulate_keystrokes("enter");
    assert_eq!(
        events.try_recv().unwrap(),
        Picked::Model(Model {
            id: Some("sonnet".into()),
            ..Model::default()
        })
    );
    cx.simulate_keystrokes("escape");
    assert_eq!(events.try_recv().unwrap(), Picked::Cancel);
    assert!(events.try_recv().is_err());
}

#[gpui::test]
fn a_custom_id_requires_a_provider_and_passes_validation(cx: &mut TestAppContext) {
    let (picker, cx) = open(cx, None);
    let mut events = cx.events(&picker);
    cx.simulate_input("my-MODEL");
    cx.simulate_keystrokes("enter");
    assert!(events.try_recv().is_err());
    click(cx, "model-custom-codex");
    assert_eq!(
        events.try_recv().unwrap(),
        Picked::Model(Model {
            id: Some("my-MODEL".into()),
            ..codex()
        })
    );
    cx.simulate_input(" invalid");
    click(cx, "model-custom-claude");
    assert!(cx.debug_bounds("model-error").is_some());
    assert!(events.try_recv().is_err());
}

#[gpui::test]
fn discovery_keeps_the_keyboard_choice_and_includes_gateway_models(cx: &mut TestAppContext) {
    let (picker, cx) = open(cx, None);
    let mut events = cx.events(&picker);
    cx.simulate_input("test-model");
    cx.simulate_keystrokes("down down");
    let mut catalog = models::builtins();
    catalog.push(OptionRow {
        efforts: vec![],
        is_default: false,
        title: "Test model".into(),
        group: "Codex · Work".into(),
        model: Model {
            id: Some("test-model".into()),
            backend: Some("work".into()),
            ..codex()
        },
    });
    picker.update(cx, |picker, cx| {
        picker.load(Ok(catalog), cx);
        cx.notify();
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(
        events.try_recv().unwrap(),
        Picked::Model(Model {
            id: Some("test-model".into()),
            ..codex()
        })
    );
    cx.simulate_keystrokes("up up enter");
    assert_eq!(
        events.try_recv().unwrap(),
        Picked::Model(Model {
            id: Some("test-model".into()),
            backend: Some("work".into()),
            ..codex()
        })
    );
    cx.simulate_input("-v2");
    click(cx, "model-custom-codex-work");
    assert_eq!(
        events.try_recv().unwrap(),
        Picked::Model(Model {
            id: Some("test-model-v2".into()),
            backend: Some("work".into()),
            ..codex()
        })
    );
}

#[gpui::test]
fn offline_picker_scrolls_and_keeps_provider_defaults_available(cx: &mut TestAppContext) {
    let (picker, cx) = open(cx, Some(codex()));
    picker.update(cx, |picker, cx| {
        picker.load(Err("Offline".into()), cx);
        cx.notify();
    });
    let mut events = cx.events(&picker);
    cx.simulate_keystrokes("up enter");
    assert_eq!(events.try_recv().unwrap(), Picked::Inherit);
    cx.simulate_keystrokes("up enter");
    let expected = models::builtins()
        .into_iter()
        .rev()
        .find(|row| row.model.id.is_some())
        .unwrap();
    let last = cx.debug_bounds("model-fable").unwrap();
    assert!(last.bottom() <= cx.debug_bounds("model-picker").unwrap().bottom());
    assert_eq!(events.try_recv().unwrap(), Picked::Model(expected.model));
    cx.simulate_input("Codex");
    click(cx, "model-codex");
    assert_eq!(events.try_recv().unwrap(), Picked::Model(codex()));
}
