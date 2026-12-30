use super::{Served, close, until, work};
use crate::shell::{DelegateDraft, tests::click};
use gpui::{TestAppContext, px, size};

#[gpui::test]
fn a_delegation_sends_only_the_selected_draft_to_a_linked_chat(cx: &mut TestAppContext) {
    let served = Served::new();
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1200.), px(900.)));
    work(&served, &shell, view);
    let parent = view.read(|cx| {
        let s = shell.read(cx);
        s.spaces[0].threads[s.spaces[0].selected].clone()
    });
    let parent_id = view.read(|cx| parent.read(cx).id().to_owned());
    view.update(|window, cx| parent.update(cx, |chat, cx| chat.focus_draft(window, cx)));
    view.simulate_input("Check the serializer");
    view.run_until_parked();
    click(view, "delegate-draft");
    view.simulate_keystrokes("escape");
    assert_eq!(
        view.read(|cx| parent.read(cx).draft_text(cx)).as_deref(),
        Some("Check the serializer")
    );
    view.dispatch_action(DelegateDraft);
    view.simulate_keystrokes("enter");
    until(view, |cx| {
        cx.read(|cx| {
            shell.read(cx).spaces[0]
                .threads
                .iter()
                .any(|t| t.read(cx).parent_id().as_deref() == Some(parent_id.as_str()))
        })
    });
    until(view, |cx| {
        cx.read(|cx| shell.read(cx).delegating.is_empty())
    });
    let table = view.read(|cx| {
        let s = shell.read(cx);
        let space = &s.spaces[0];
        assert_eq!(space.threads[space.selected], parent);
        let child = space
            .threads
            .iter()
            .find(|t| t.read(cx).parent_id().as_deref() == Some(&parent_id))
            .unwrap();
        assert_eq!(parent.read(cx).draft_text(cx).as_deref(), Some(""));
        child.read(cx).id().to_owned()
    });
    let delegated = served.engine.thread(&table).unwrap();
    assert_eq!(delegated.record().delegated_by(), Some(parent_id.as_str()));
    assert_eq!(
        delegated.record().permissions,
        globe_core::runtime::Permissions::Manual
    );
    close(&shell, view);
}
