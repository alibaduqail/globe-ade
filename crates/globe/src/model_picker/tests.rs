use super::{ModelPicker, Picked, split};
use crate::{
    accounts::Provider,
    models::{Catalog, Model},
};
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    MouseButton, ParentElement, Render, Styled, TestAppContext, VisualTestContext, Window, div,
    point, px, size,
};
use gpui_component::{
    Root,
    input::{Enter, Escape},
};

/// Everything picked since the last look.
macro_rules! picked {
    ($events:ident) => {
        std::iter::from_fn(|| $events.try_recv().ok()).collect::<Vec<_>>()
    };
}

struct Host(Option<Entity<ModelPicker>>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .on_action(|_: &Enter, _, _| panic!("submitted the parent form"))
            .on_action(|_: &Escape, _, _| panic!("closed settings"))
            .on_key_down(|e: &KeyDownEvent, _, _| {
                assert!(!matches!(e.keystroke.key.as_str(), "enter" | "escape"))
            })
            .children(self.0.clone())
    }
}

const SELECT_ALL: &str = "secondary-a";

fn open(cx: &mut TestAppContext, current: Model) -> (Entity<ModelPicker>, &mut VisualTestContext) {
    show(cx, current, None)
}

/// `effort` adds the slider, starting from the level that was chosen before.
fn show<'a>(
    cx: &'a mut TestAppContext,
    current: Model,
    effort: Option<Option<&str>>,
) -> (Entity<ModelPicker>, &'a mut VisualTestContext) {
    let (root, cx) = cx.add_window_view(|window, cx| {
        let host = cx.new(|_| Host(None));
        Root::new(host, window, cx)
    });
    cx.simulate_resize(size(px(600.), px(400.)));
    let picker = cx.update(|window, cx| {
        let picker = cx.new(|cx| {
            let picker = ModelPicker::new(current, window, cx);
            match effort {
                Some(chosen) => picker.with_effort(chosen.map(String::from)),
                None => picker,
            }
        });
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let host = root.read(cx).view().clone().downcast::<Host>().unwrap();
        host.update(cx, |host, cx| {
            host.0 = Some(picker.clone());
            cx.notify();
        });
        picker
    });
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

fn model(provider: Provider, id: &str) -> Model {
    Model {
        provider,
        id: Some(id.into()),
        backend: None,
    }
}

fn claude(id: &str) -> Picked {
    Picked::Model(model(Provider::Claude, id))
}

fn codex(id: &str) -> Picked {
    Picked::Model(model(Provider::Codex, id))
}

fn level(name: &str) -> Picked {
    Picked::Effort(name.into())
}

#[test]
fn a_name_splits_into_a_family_and_exactly_one_version() {
    for (name, family, version) in [
        ("Opus 5.6", "Opus", "5.6"),
        ("GPT-6.3-Astra", "GPT Astra", "6.3"),
        ("GPT-6.1 Terra", "GPT Terra", "6.1"),
        ("Sonnet 5", "Sonnet", "5"),
        ("Llama 3.1 70B", "Llama 70B", "3.1"),
    ] {
        assert_eq!(split(name), Some((family.into(), version.into())), "{name}");
    }
    for name in [
        "o3",
        "qwen3-coder:30b",
        "Mix 2 of 3",
        "4.5",
        "Local",
        "v1. beta",
        "",
    ] {
        assert_eq!(split(name), None, "{name}");
    }
}

#[gpui::test]
fn every_version_of_every_provider_is_in_one_list(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    // An unset choice opens on the model it would run.
    let (picker, cx) = open(cx, Model::default());
    let mut events = cx.events(&picker);
    let current = cx.debug_bounds("model-current").unwrap();
    let fable = cx.debug_bounds("model-fable").unwrap();
    assert!(fable.contains(&current.center()));
    let newest = cx.debug_bounds("model-opus").unwrap();
    let older = cx.debug_bounds("model-claude-opus-5-5").unwrap();
    let oldest = cx.debug_bounds("model-claude-opus-4-6").unwrap();
    assert_eq!(newest.top(), older.top());
    assert!(newest.right() <= older.left() && older.right() <= oldest.left());
    // The newest version of each family starts at the same place, whoever made it.
    let codex_row = cx.debug_bounds("model-gpt-6.3-astra").unwrap();
    assert_eq!(
        (fable.left(), codex_row.left()),
        (newest.left(), newest.left())
    );
    assert!(codex_row.top() > fable.bottom());

    click(cx, "model-claude-opus-4-8");
    assert_eq!(events.try_recv().unwrap(), claude("claude-opus-4-8"));
    let current = cx.debug_bounds("model-current").unwrap();
    assert_eq!(current.top(), newest.top());
    // The name of a family picks its newest version.
    let name = point(newest.left() - px(30.), newest.center().y);
    cx.simulate_click(name, Modifiers::default());
    assert_eq!(events.try_recv().unwrap(), claude("opus"));
    assert!(events.try_recv().is_err());
}

#[gpui::test]
fn provider_shortcuts_clear_search_and_jump_within_the_focused_list(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = open(cx, Model::default());
    let mut events = cx.events(&picker);
    cx.simulate_input("opus");
    assert!(cx.debug_bounds("model-jump-hint").is_some());
    cx.simulate_keystrokes("secondary-shift-down");
    assert!(cx.debug_bounds("model-gpt-6.3-astra").is_some());
    assert!(events.try_recv().is_err());
    cx.simulate_keystrokes("secondary-9");
    assert!(events.try_recv().is_err());
    cx.simulate_keystrokes("secondary-2");
    assert_eq!(picked!(events), [codex("gpt-6.2-sol"), Picked::Done]);
    cx.simulate_keystrokes("secondary-shift-up secondary-shift-up enter");
    assert_eq!(picked!(events), [codex("gpt-6.2-sol"), Picked::Done]);
}

#[gpui::test]
fn model_numbers_follow_filtered_versions_and_open_their_effort(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    cx.simulate_input("opus 5");
    cx.simulate_keystrokes("secondary-2");
    assert!(cx.debug_bounds("model-jump-hint").is_none());
    cx.simulate_keystrokes("up enter");
    assert_eq!(
        picked!(events),
        [claude("claude-opus-5-5"), level("high"), Picked::Done]
    );
}

#[gpui::test]
fn arrows_move_between_families_and_versions(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = open(cx, Model::default());
    let mut events = cx.events(&picker);
    cx.simulate_keystrokes("enter");
    assert_eq!(events.try_recv().unwrap(), claude("fable"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    cx.simulate_keystrokes("up right right enter");
    assert_eq!(events.try_recv().unwrap(), claude("claude-opus-5"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    // A family that holds the current version is entered there. Its ends stop the arrows.
    cx.simulate_keystrokes("down up left left left left enter");
    assert_eq!(events.try_recv().unwrap(), claude("opus"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    cx.simulate_keystrokes("up right enter");
    assert_eq!(events.try_recv().unwrap(), codex("gpt-6.2-sol"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    cx.simulate_keystrokes("tab down enter");
    assert_eq!(events.try_recv().unwrap(), claude("opus"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    cx.simulate_keystrokes("escape");
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    assert!(events.try_recv().is_err());
}

#[gpui::test]
fn searching_filters_families_and_versions_together(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = open(cx, model(Provider::Codex, "gpt-6.3-astra"));
    let mut events = cx.events(&picker);
    cx.simulate_input("5.6");
    for shown in ["model-opus", "model-sonnet"] {
        assert!(cx.debug_bounds(shown).is_some(), "{shown}");
    }
    for hidden in [
        "model-claude-opus-5-5",
        "model-fable",
        "model-gpt-6.3-astra",
    ] {
        assert!(cx.debug_bounds(hidden).is_none(), "{hidden}");
    }
    cx.simulate_keystrokes(SELECT_ALL);
    cx.simulate_input("opus 5");
    assert!(cx.debug_bounds("model-claude-opus-5-5").is_some());
    assert!(cx.debug_bounds("model-claude-opus-4-8").is_none());
    assert!(cx.debug_bounds("model-sonnet").is_none());
    // The arrow keys still edit a search instead of changing the version.
    cx.simulate_keystrokes("left right enter");
    assert_eq!(events.try_recv().unwrap(), claude("opus"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    cx.simulate_keystrokes(SELECT_ALL);
    cx.simulate_input("codex sol");
    cx.simulate_keystrokes("enter");
    assert_eq!(events.try_recv().unwrap(), codex("gpt-6.2-sol"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    cx.simulate_keystrokes(SELECT_ALL);
    cx.simulate_keystrokes("backspace");
    let current = cx.debug_bounds("model-current").unwrap();
    assert!(
        cx.debug_bounds("model-gpt-6.2-sol")
            .unwrap()
            .contains(&current.center())
    );
}

#[gpui::test]
fn an_unlisted_id_needs_an_explicit_provider(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = open(cx, Model::default());
    let mut events = cx.events(&picker);
    cx.simulate_input("my-MODEL");
    cx.simulate_keystrokes("enter");
    assert!(events.try_recv().is_err());
    click(cx, "model-typed-codex");
    assert_eq!(events.try_recv().unwrap(), codex("my-MODEL"));
    cx.simulate_input(" with spaces");
    assert!(cx.debug_bounds("model-typed-codex").is_none());
    assert!(cx.debug_bounds("model-note").is_some());

    // Part of a listed id can still be an id of its own, after the real matches.
    cx.simulate_keystrokes(SELECT_ALL);
    cx.simulate_input("gpt-6");
    let typed = cx.debug_bounds("model-typed-claude").unwrap();
    assert!(cx.debug_bounds("model-gpt-6.2-sol").unwrap().bottom() <= typed.top());
    cx.simulate_keystrokes("enter");
    assert_eq!(events.try_recv().unwrap(), codex("gpt-6.3-astra"));
    cx.simulate_keystrokes(SELECT_ALL);
    cx.simulate_input("gpt-6.2-sol");
    assert!(cx.debug_bounds("model-typed-claude").is_none());
}

#[gpui::test]
fn a_typed_current_model_stays_visible(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, model(Provider::Codex, "local-model"), Some(None));
    let mut events = cx.events(&picker);
    let row = cx.debug_bounds("model-local-model").unwrap();
    let current = cx.debug_bounds("model-current").unwrap();
    assert!(row.contains(&current.center()));
    // Codex has not said which levels it takes, so none are offered.
    assert!(cx.debug_bounds("effort-none").is_some());
    cx.simulate_keystrokes("tab enter");
    assert_eq!(events.try_recv().unwrap(), codex("local-model"));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
}

#[gpui::test]
fn a_list_that_reloads_under_the_pointer_cannot_change_the_choice(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = open(cx, Model::default());
    let mut events = cx.events(&picker);
    let remove = |cx: &mut VisualTestContext, id: &str| {
        cx.update(|_, cx| {
            let catalog = cx.global_mut::<Catalog>();
            let mut groups = catalog.groups().to_vec();
            groups.retain(|group| group.provider == Provider::Claude);
            groups[0].entries.retain(|entry| entry.id != id);
            catalog.accept(Provider::Claude, Ok(groups));
        });
        cx.run_until_parked();
    };
    // The version under the pointer moves away.
    let version = cx.debug_bounds("model-claude-sonnet-5-5").unwrap().center();
    cx.simulate_mouse_down(version, MouseButton::Left, Modifiers::default());
    remove(cx, "sonnet");
    let moved = cx.debug_bounds("model-claude-sonnet-5-5").unwrap();
    assert!(!moved.contains(&version));
    cx.simulate_mouse_up(version, MouseButton::Left, Modifiers::default());
    assert!(events.try_recv().is_err());
    // The name under the pointer stays, but would now mean another version.
    let newest = cx.debug_bounds("model-opus").unwrap();
    let name = point(newest.left() - px(30.), newest.center().y);
    cx.simulate_mouse_down(name, MouseButton::Left, Modifiers::default());
    remove(cx, "opus");
    cx.simulate_mouse_up(name, MouseButton::Left, Modifiers::default());
    assert!(events.try_recv().is_err());
    let newest = cx.debug_bounds("model-claude-opus-5-5").unwrap();
    let name = point(newest.left() - px(30.), newest.center().y);
    cx.simulate_click(name, Modifiers::default());
    assert_eq!(events.try_recv().unwrap(), claude("claude-opus-5-5"));
}

#[gpui::test]
fn a_backend_is_named_and_an_empty_one_says_how_to_use_it(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let work = Model {
        backend: Some("work".into()),
        ..model(Provider::Codex, "gpt-6.3-astra")
    };
    cx.update(|cx| {
        let catalog = cx.global_mut::<Catalog>();
        let codex = catalog
            .groups()
            .iter()
            .find(|g| g.provider == Provider::Codex)
            .unwrap()
            .clone();
        let mut backend = codex.clone();
        backend.backend = Some("work".into());
        backend.name = "Codex · Work".into();
        let mut empty = backend.clone();
        empty.backend = Some("local".into());
        empty.entries.clear();
        catalog.accept(Provider::Codex, Ok(vec![codex, backend, empty]));
    });
    let (picker, cx) = open(cx, Model::default());
    let mut events = cx.events(&picker);
    let own = cx.debug_bounds("model-gpt-6.2-sol").unwrap();
    let theirs = cx.debug_bounds("model-work-gpt-6.3-astra").unwrap();
    // A row between them holds the backend's name.
    assert!(theirs.top() - own.bottom() > own.size.height);
    click(cx, "model-work-gpt-6.3-astra");
    assert_eq!(events.try_recv().unwrap(), Picked::Model(work));
    cx.simulate_keystrokes("up up up up up up up down down down down down down down enter");
    assert!(matches!(events.try_recv().unwrap(), Picked::Model(_)));
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    cx.simulate_input("llama-4");
    click(cx, "model-typed-codex-local");
    assert_eq!(
        events.try_recv().unwrap(),
        Picked::Model(Model {
            backend: Some("local".into()),
            ..model(Provider::Codex, "llama-4")
        })
    );
}

#[gpui::test]
fn the_slider_sets_a_level_by_click_drag_and_keyboard(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    click(cx, "effort-low");
    assert_eq!(events.try_recv().unwrap(), level("low"));
    // Pressing beside a name does the same as pressing the name.
    let slider = cx.debug_bounds("effort-slider").unwrap();
    let at = |cx: &mut VisualTestContext, name| {
        let name = cx.debug_bounds(name).unwrap();
        point(slider.left() + px(3.), name.center().y)
    };
    let max = at(cx, "effort-max");
    cx.simulate_mouse_down(max, MouseButton::Left, Modifiers::default());
    assert_eq!(events.try_recv().unwrap(), level("max"));
    let medium = at(cx, "effort-medium");
    cx.simulate_mouse_move(medium, MouseButton::Left, Modifiers::default());
    assert_eq!(events.try_recv().unwrap(), level("medium"));
    // The drag keeps going outside the slider, and stops at its ends.
    let below = point(slider.left() - px(40.), px(395.));
    cx.simulate_mouse_move(below, MouseButton::Left, Modifiers::default());
    assert_eq!(events.try_recv().unwrap(), level("low"));
    cx.simulate_mouse_up(below, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(max, None, Modifiers::default());
    assert!(events.try_recv().is_err());

    // The arrows stay on the slider until Tab, a search or the pointer takes them back.
    cx.simulate_keystrokes("up up");
    assert_eq!(events.try_recv().unwrap(), level("medium"));
    assert_eq!(events.try_recv().unwrap(), level("high"));
    // Turning the level of a highlighted model chooses that model.
    cx.simulate_keystrokes("tab up tab down tab");
    assert_eq!(picked!(events), [claude("opus"), level("medium")]);
    cx.simulate_keystrokes("enter");
    assert_eq!(picked!(events), [claude("opus"), Picked::Done]);
    cx.simulate_keystrokes("tab enter");
    assert_eq!(events.try_recv().unwrap(), Picked::Done);
    assert!(events.try_recv().is_err());
}

/// How many levels the effort column offers, and which one it lights.
fn offered(picker: &Entity<ModelPicker>, cx: &VisualTestContext) -> Option<(usize, String)> {
    picker.read_with(cx, |picker, cx| {
        let gauge = picker.gauge(cx)?.ok()?;
        Some((gauge.levels.len(), gauge.level?))
    })
}

#[gpui::test]
fn the_effort_column_belongs_to_the_model_enter_picks(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    assert_eq!(offered(&picker, cx), Some((5, "high".into())));
    cx.simulate_input("sol");
    assert_eq!(offered(&picker, cx), Some((7, "xhigh".into())));
    // Going to the column and back to change nothing changes nothing.
    cx.simulate_keystrokes("tab escape");
    assert_eq!(picked!(events), [Picked::Done]);
    cx.simulate_keystrokes("enter");
    assert_eq!(picked!(events), [codex("gpt-6.2-sol"), Picked::Done]);
}

#[gpui::test]
fn a_level_turned_for_a_searched_model_chooses_that_model(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    cx.simulate_input("sol");
    cx.simulate_keystrokes("tab down enter");
    assert_eq!(
        picked!(events),
        [codex("gpt-6.2-sol"), level("high"), Picked::Done]
    );
}

#[gpui::test]
fn the_pointer_crosses_other_models_on_its_way_to_the_slider(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    let over = |cx: &mut VisualTestContext, name| {
        let at = cx.debug_bounds(name).unwrap().center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
    };
    // What Enter would pick is what the column shows.
    over(cx, "model-gpt-6.2-sol");
    assert_eq!(offered(&picker, cx), Some((7, "xhigh".into())));
    over(cx, "effort-low");
    assert_eq!(offered(&picker, cx), Some((5, "high".into())));
    click(cx, "effort-low");
    assert_eq!(picked!(events), [level("low")]);
    cx.simulate_keystrokes("enter");
    assert_eq!(picked!(events), [Picked::Done]);

    // A search names a model, which the pointer cannot take back.
    cx.simulate_input("sol");
    over(cx, "model-gpt-6.2-sol");
    over(cx, "effort-high");
    click(cx, "effort-high");
    assert_eq!(picked!(events), [codex("gpt-6.2-sol"), level("high")]);
}

#[gpui::test]
fn a_drag_stays_with_the_model_it_started_on(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    cx.simulate_input("opus");
    let max = cx.debug_bounds("effort-max").unwrap().center();
    cx.simulate_mouse_down(max, MouseButton::Left, Modifiers::default());
    assert_eq!(picked!(events), [claude("opus"), level("max")]);
    // The model leaves the list while the button is down.
    cx.update(|_, cx| {
        let catalog = cx.global_mut::<Catalog>();
        let mut groups = catalog.groups().to_vec();
        groups.retain(|group| group.provider == Provider::Claude);
        groups[0].entries.retain(|entry| entry.id != "opus");
        catalog.accept(Provider::Claude, Ok(groups));
    });
    cx.run_until_parked();
    let low = cx.debug_bounds("effort-low").unwrap().center();
    cx.simulate_mouse_move(low, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(low, MouseButton::Left, Modifiers::default());
    assert_eq!(picked!(events), []);
}

#[gpui::test]
fn a_model_that_is_not_listed_yet_keeps_the_effort_column(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let work = Model {
        backend: Some("work".into()),
        ..model(Provider::Claude, "opus")
    };
    let (picker, cx) = show(cx, work, Some(None));
    let mut events = cx.events(&picker);
    cx.simulate_keystrokes("tab down enter");
    // No level is known for it, so Down lands on the first. No other model is chosen.
    assert_eq!(picked!(events), [level("low"), Picked::Done]);
}

#[gpui::test]
fn the_slider_follows_the_model(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(Some("xhigh")));
    let shown = |cx: &VisualTestContext| {
        picker.read_with(cx, |picker, cx| {
            picker.gauge(cx).unwrap().ok().map(|gauge| {
                let lit = gauge.lit();
                (gauge.levels.len(), lit, gauge.level)
            })
        })
    };
    assert_eq!(shown(cx), Some((5, 4, Some("xhigh".into()))));
    // This version has no extra high, and the next one has no levels at all.
    click(cx, "model-claude-opus-4-6");
    assert_eq!(shown(cx), Some((4, 2, Some("medium".into()))));
    click(cx, "model-claude-haiku-4-5-20251001");
    assert_eq!(shown(cx), None);
    assert!(cx.debug_bounds("effort-none").is_some());
    // The choice is still there for a model that takes it.
    click(cx, "model-gpt-6.3-astra");
    assert_eq!(shown(cx), Some((7, 4, Some("xhigh".into()))));
    // Its seven levels share the height that five had, and every name fits.
    let slider = cx.debug_bounds("effort-slider").unwrap();
    let mut floor = slider.bottom();
    for name in [
        "effort-low",
        "effort-medium",
        "effort-high",
        "effort-xhigh",
        "effort-max",
        "effort-ultra",
        "effort-persistent",
    ] {
        let step = cx.debug_bounds(name).unwrap();
        assert!((step.bottom() - floor).abs() < px(1.), "{name}");
        assert!(step.size.height >= px(18.), "{name}");
        floor = step.top();
    }
    assert!((floor - slider.top()).abs() < px(1.));
}

#[gpui::test]
fn the_slider_is_empty_until_a_level_is_known(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    assert!(cx.debug_bounds("effort-fill").is_some());
    // Claude has not reported what this one runs at, though it has as many levels.
    click(cx, "model-haiku");
    cx.run_until_parked();
    assert!(cx.debug_bounds("effort-fill").is_none());
    assert_eq!(events.try_recv().unwrap(), claude("haiku"));
    click(cx, "effort-low");
    assert_eq!(events.try_recv().unwrap(), level("low"));
    assert!(cx.debug_bounds("effort-fill").is_some());
}

#[gpui::test]
fn versions_that_do_not_fit_scroll_into_view(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let (picker, cx) = show(cx, Model::default(), Some(None));
    let mut events = cx.events(&picker);
    cx.simulate_resize(size(px(391.), px(400.)));
    cx.run_until_parked();
    let edge = cx.debug_bounds("effort").unwrap().left();
    let right = |cx: &mut VisualTestContext, name| cx.debug_bounds(name).unwrap().right();
    assert!(right(cx, "model-claude-opus-4-6") > edge);
    cx.simulate_keystrokes("up right right right right right");
    cx.run_until_parked();
    assert!(right(cx, "model-claude-opus-4-6") <= edge);
    assert!(events.try_recv().is_err());
    // It can be clicked where it is now, and going back brings the newest one with it.
    click(cx, "model-claude-opus-4-6");
    assert_eq!(events.try_recv().unwrap(), claude("claude-opus-4-6"));
    cx.simulate_keystrokes("left left left left left enter");
    assert_eq!(events.try_recv().unwrap(), claude("opus"));
    assert_eq!(
        cx.debug_bounds("model-opus").unwrap().left(),
        cx.debug_bounds("model-sonnet").unwrap().left()
    );
}
