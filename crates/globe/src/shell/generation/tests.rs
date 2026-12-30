use crate::shell::{
    settings::Panel,
    tests::{click, setup},
};
use globe_engine::generation::{Config, Purpose};
use gpui::{TestAppContext, px, size};

#[gpui::test]
fn enabling_automatic_titles_is_separate_from_saving_and_can_be_revoked(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1400.), px(950.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(root.path().join("spaces.json"));
            s.open_panel(Panel::Generation, window, cx);
        });
    });
    w.run_until_parked();
    click(w, "generation-add");
    click(w, "generation-codex");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        assert!(s.generation.editor.as_ref().unwrap().provider == super::Provider::Codex);
    });
    click(w, "generation-models");
    click(w, "generation-model-0");
    shell.read_with(w, |s, cx| {
        let editor = s.generation.editor.as_ref().unwrap();
        assert_eq!(editor.model.read(cx).value(), editor.choices[0].as_str());
        assert!(editor.key.read(cx).value().is_empty());
    });
    click(w, "generation-custom");
    w.run_until_parked();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let editor = s.generation.editor.as_ref().unwrap();
            for (field, value) in [
                (&editor.name, "Local"),
                (&editor.model, "small"),
                (&editor.url, "http://127.0.0.1:11434/v1"),
                (&editor.key, "sk-secret"),
            ] {
                field.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        })
    });
    click(w, "generation-save");
    w.run_until_parked();
    assert!(w.debug_bounds("generation-error").is_some());
    assert!(Config::read(root.path()).unwrap().generators.is_empty());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.generation
                .editor
                .as_ref()
                .unwrap()
                .key
                .update(cx, |key, cx| key.set_value("", window, cx));
        });
    });
    click(w, "generation-save");
    w.run_until_parked();
    let read = || Config::read(root.path()).unwrap();
    assert_eq!(read().generators.len(), 1);
    assert!(read().titles.is_none() && read().git.is_none());
    click(w, "generation-titles-0");
    w.run_until_parked();
    assert!(read().selected(Purpose::Title).is_some());
    assert!(read().selected(Purpose::Commit).is_none());
    click(w, "generation-git-0");
    w.run_until_parked();
    assert!(read().selected(Purpose::Branch).is_some());
    click(w, "generation-titles-0");
    w.run_until_parked();
    assert!(read().selected(Purpose::Title).is_none());
    click(w, "generation-remove-0");
    click(w, "generation-confirm-remove");
    w.run_until_parked();
    assert!(read().generators.is_empty() && read().git.is_none());
}
