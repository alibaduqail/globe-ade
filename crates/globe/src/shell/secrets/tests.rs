use crate::{
    chat::{State, tests::wait_for},
    shell::tests::{click, setup},
};
use gpui::{ClipboardItem, TestAppContext, px, size};
use serde_json::json;
use std::time::Duration;

#[gpui::test]
fn private_entry_never_submits_on_enter_or_reaches_the_draft_or_clipboard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let provider = folder.path().join("fixture");
    let init = json!({"type":"system","subtype":"init","session_id":"fixture",
                      "cwd":project,"model":"claude-haiku-5-5","tools":[]});
    globe_testing::script(
        &provider,
        &format!(
            "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{init}'\nwhile IFS= read -r line; do :; done\n"
        ),
    );
    cx.executor().allow_parking();
    let (shell, view) = setup(cx);
    view.simulate_resize(size(px(1120.), px(960.)));
    view.update(|w, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(folder.path().join("spaces.json"));
            s.open_folders(vec![project], w, cx);
        });
    });
    view.run_until_parked();
    let chat = view.read(|cx| {
        let s = shell.read(cx);
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    });
    view.simulate_input("Start fixture");
    view.update(|w, cx| chat.update(cx, |chat, cx| chat.submit_to(provider, w, cx)));
    wait_for(view, "active local fixture", |v| {
        v.read(|cx| {
            let chat = chat.read(cx);
            chat.summary().state == State::Running
                && super::scope(&shell.read(cx).engine, chat.id()).is_some()
                && chat.draft_text(cx).is_some_and(|s| s.is_empty())
        })
    });
    view.simulate_input("unsent draft");
    let ask = |id: &str, v: &mut gpui::VisualTestContext| {
        v.update(|w, cx| {
            let request = serde_json::from_value(json!({
                "label":"Fixture", "reason":"Test a local command", "delivery":"file", "timeoutMs":5000
            })).unwrap();
            let thread = chat.read(cx).id().to_owned();
            shell.update(cx, |s, cx| s.request_secret(id.to_owned(), thread, request, w, cx));
        });
        v.run_until_parked();
        click(v, "secret-review");
        v.run_until_parked();
        v.simulate_input("sample-private-value");
        v.simulate_keystrokes("secondary-z enter");
        v.run_until_parked();
        assert!(v.debug_bounds("secret-save").is_some());
        v.read(|cx| {
            let pending = shell.read(cx).secrets.pending.as_ref().unwrap();
            let super::Stage::Editing(form) = &pending.stage else {
                panic!("Enter submitted the private form")
            };
            let super::Entry::Input { state, .. } = &form.fields[0] else {
                panic!("Expected the private editor")
            };
            assert!(state.read(cx).presentation().is_masked());
            assert_eq!(state.read(cx).text().to_string(), "sample-private-value");
        });
    };
    ask("first", view);
    view.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("original".into())));
    view.simulate_keystrokes("secondary-a secondary-c secondary-x");
    view.read(|cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("original")
        )
    });
    click(view, "secret-save");
    view.run_until_parked();
    assert!(view.debug_bounds("secret-save").is_some());
    click(view, "secret-decline");
    view.run_until_parked();
    assert!(view.debug_bounds("secret-save").is_none());
    let mut accounts = globe_core::credentials::Config::default();
    accounts.add("Work", "work.example").unwrap();
    accounts.save(folder.path(), &Default::default()).unwrap();
    ask("named", view);
    click(view, "secret-source-0");
    view.run_until_parked();
    click(view, "secret-provider-0-1");
    view.read(|cx|{
        let request=shell.read(cx).secrets.pending.as_ref().unwrap();
        let super::Stage::Editing(form)=&request.stage else {panic!("private request")};
        assert!(matches!(&form.fields[0], super::Entry::Input{provider:Some(name),reference:true,..} if name=="Work"));
        assert!(!form.allow_files);
    });
    click(view, "secret-decline");
    view.run_until_parked();
    ask("second", view);
    view.update(|_, cx| shell.update(cx, |s, cx| s.cancel_secret("first", cx)));
    assert!(view.debug_bounds("secret-save").is_some());
    view.executor().advance_clock(Duration::from_secs(6));
    view.run_until_parked();
    assert!(view.debug_bounds("secret-save").is_none());
    assert!(!folder.path().join("secret-files").exists());
    ask("third", view);
    click(view, "secret-file-access");
    view.run_until_parked();
    view.simulate_keystrokes("enter secondary-enter");
    view.run_until_parked();
    assert!(view.debug_bounds("secret-save").is_some());
    assert!(!folder.path().join("secret-files").exists());
    click(view, "secret-save");
    wait_for(view, "approved file", |v| {
        v.read(|cx| shell.read(cx).secrets.grants.len() == 1)
    });
    let path = std::fs::read_dir(folder.path().join("secret-files"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(std::fs::read(&path).unwrap(), b"sample-private-value");
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.open_panel(crate::shell::Panel::Secrets, w, cx)
        })
    });
    view.run_until_parked();
    click(view, "secret-revoke-0");
    view.run_until_parked();
    assert!(!path.exists());
    assert!(view.debug_bounds("secret-revoke-0").is_none());
    view.read(|cx| {
        assert!(chat.read(cx).turns().iter().all(|turn| {
            !serde_json::to_string(&**turn)
                .unwrap()
                .contains("sample-private-value")
        }));
        assert_eq!(
            chat.read(cx).draft_text(cx).as_deref(),
            Some("unsent draft")
        )
    });
    view.update(|_, cx| shell.update(cx, |s, cx| s.shutdown(cx)));
}
#[gpui::test]
fn owner_saves_only_a_reference_and_removing_the_provider_clears_its_project_access(
    cx: &mut TestAppContext,
) {
    use super::providers::Edit;
    use crate::shell::settings::Panel;
    use globe_core::credentials::{Agent, Config};
    let profile = tempfile::tempdir().unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1430.), px(1020.)));
    let project = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(profile.path().join("spaces.json"));
            s.open_panel(Panel::Secrets, window, cx);
            super::space_id(&s.spaces[s.active].project.root)
        })
    });
    w.run_until_parked();
    click(w, "secrets-add");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let Some(Edit::Provider { name, account, .. }) = s.secrets.providers.edit.as_ref()
            else {
                panic!("provider form")
            };
            assert!(account.read(cx).presentation().is_masked());
            name.update(cx, |state, cx| state.set_value("Work", window, cx));
            account.update(cx, |state, cx| state.set_value("work.example", window, cx));
        })
    });
    click(w, "secrets-save");
    w.run_until_parked();
    click(w, "secrets-bind-ANTHROPIC_API_KEY");
    w.simulate_input("not-a-reference");
    click(w, "secrets-save");
    w.run_until_parked();
    assert!(w.debug_bounds("secrets-error").is_some());
    assert!(
        Config::read(profile.path())
            .unwrap()
            .binding(&project, Agent::Claude)
            .is_none()
    );
    let address = "op://vault/item/key";
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let Some(Edit::Bind { reference, .. }) = s.secrets.providers.edit.as_ref() else {
                panic!("credential form")
            };
            assert!(reference.read(cx).presentation().is_masked());
            reference.update(cx, |state, cx| state.set_value(address, window, cx));
        })
    });
    click(w, "secrets-verify");
    w.run_until_parked();
    assert!(
        w.debug_bounds("secrets-error").is_some(),
        "the test app never launches op"
    );
    click(w, "secrets-save");
    w.run_until_parked();
    let store = Config::read(profile.path()).unwrap();
    assert_eq!(
        store.binding(&project, Agent::Claude).unwrap().reference,
        address
    );
    assert!(store.binding(&project, Agent::Codex).is_none());
    click(w, "secrets-edit-0");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let Some(Edit::Provider { name, account, .. }) = s.secrets.providers.edit.as_ref()
            else {
                panic!("edit provider form")
            };
            assert!(account.read(cx).presentation().is_masked());
            assert_eq!(account.read(cx).value().as_ref(), "work.example");
            name.update(cx, |state, cx| state.set_value("Engineering", window, cx));
        })
    });
    click(w, "secrets-save");
    w.run_until_parked();
    let store = Config::read(profile.path()).unwrap();
    let binding = store.binding(&project, Agent::Claude).unwrap();
    assert_eq!(binding.provider, "Engineering");
    assert_eq!(binding.reference, address);
    assert_eq!(store.uses("Engineering"), 1);
    click(w, "secrets-remove-0");
    click(w, "secrets-cancel");
    assert!(Config::read(profile.path()).unwrap() == store);
    click(w, "secrets-remove-0");
    click(w, "secrets-confirm-remove");
    w.run_until_parked();
    assert!(Config::read(profile.path()).unwrap() == Config::default());
}
