use crate::shell::{
    settings::Panel,
    tests::{click, setup},
};
use globe_core::runtime::servers::Config;
use globe_engine::engine::space_id;
use gpui::{TestAppContext, px, size};

#[cfg(target_os = "macos")]
#[gpui::test]
fn oauth_review_is_project_only_and_cancel_never_contacts_the_issuer(cx: &mut TestAppContext) {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        time::Duration,
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let profile = tempfile::tempdir().unwrap();
    let server = serde_json::json!({"mcpServers":{"demo":{"url":url}}});
    let config: Config = serde_json::from_value(server).unwrap();
    config.write(profile.path()).unwrap();
    let fake = std::thread::spawn(move || {
        for probe in [true, false] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut r = BufReader::new(&mut stream);
            for _ in 0..48 {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
                if line.trim().is_empty() {
                    break;
                }
            }
            let body = if probe {
                String::new()
            } else {
                serde_json::json!({"resource":url,"authorization_servers":["https://issuer.invalid"],"scopes_supported":["board.read"]}).to_string()
            };
            let status = if probe { 401 } else { 200 };
            write!(stream,"HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1440.), px(980.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(profile.path().join("spaces.json"));
            s.open_panel(Panel::Tools, window, cx);
        })
    });
    w.run_until_parked();
    assert!(w.debug_bounds("tools-sign-in-demo").is_none());
    click(w, "tools-project-0");
    w.run_until_parked();
    click(w, "tools-sign-in-demo");
    w.run_until_parked();
    assert!(w.debug_bounds("tools-open-browser").is_some());
    fake.join().unwrap();
    click(w, "tools-cancel-sign-in");
    w.run_until_parked();
    assert!(w.debug_bounds("tools-sign-in-demo").is_some());
    assert!(Config::read(profile.path()).unwrap() == config);
}

#[gpui::test]
fn reviewing_an_agent_server_requires_save_and_enable_in_the_chosen_scope(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join(".claude.json");
    let original = r#"{
        // Provider comments, trailing commas and public references survive parsing.
        "mcpServers":{"issues":{
            "url":"https://example.org/mcp",
            "headers":{"Authorization":"Bearer ${MY_TOKEN}","Cookie":"do-not-copy"},
        }},
    }"#;
    std::fs::write(&file, original).unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1440.), px(980.)));
    let id = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(profile.path().join("spaces.json"));
            s.open_panel(Panel::Tools, window, cx);
            space_id(&s.spaces[0].project.root)
        })
    });
    w.run_until_parked();
    assert!(w.debug_bounds("tools-discover").is_some());
    assert!(w.debug_bounds("tools-review-0").is_none());
    click(w, "tools-project-0");
    w.run_until_parked();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.find_agent_tools(Some(home.path().to_owned()), |_| None, cx);
            let closed = s.spaces.remove(0);
            s.open_tools(window, cx);
            s.spaces.insert(0, closed);
        })
    });
    w.run_until_parked();
    assert!(w.debug_bounds("tools-review-0").is_none());
    click(w, "tools-project-0");
    w.run_until_parked();
    w.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.find_agent_tools(Some(home.path().to_owned()), |_| None, cx);
        })
    });
    w.run_until_parked();
    click(w, "tools-review-0");
    shell.read_with(w, |s, cx| {
        let form = s.tools.editor.as_ref().unwrap();
        assert_eq!(form.name.read(cx).value().as_str(), "issues");
        assert_eq!(
            form.headers.read(cx).value().as_str(),
            "Authorization=Bearer ${MY_TOKEN}"
        );
    });
    click(w, "tools-cancel");
    assert!(
        Config::read(profile.path())
            .unwrap()
            .project_settings_overrides
            .is_empty()
    );
    click(w, "tools-review-0");
    click(w, "tools-save");
    w.run_until_parked();
    let config = Config::read(profile.path()).unwrap();
    assert!(config.mcp_servers.is_empty());
    assert!(!config.effective(Some(&id)).servers["issues"].enabled);
    assert!(
        !std::fs::read_to_string(profile.path().join("tools.json"))
            .unwrap()
            .contains("do-not-copy")
    );
    click(w, "tools-switch-issues");
    w.run_until_parked();
    assert!(
        Config::read(profile.path())
            .unwrap()
            .effective(Some(&id))
            .servers["issues"]
            .enabled
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), original);
}

#[gpui::test]
fn adding_an_http_server_validates_references_and_preserves_project_switches(
    cx: &mut TestAppContext,
) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1440.), px(980.)));
    let id = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(root.path().join("spaces.json"));
            s.open_panel(Panel::Tools, window, cx);
            space_id(&s.spaces[0].project.root)
        })
    });
    w.run_until_parked();
    click(w, "tools-add");
    click(w, "tools-http");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let form = s.tools.editor.as_ref().unwrap();
            form.name
                .update(cx, |v, cx| v.set_value("demo", window, cx));
            form.url.update(cx, |v, cx| {
                v.set_value("https://example.org/mcp", window, cx)
            });
            form.headers.update(cx, |v, cx| {
                v.set_value("Authorization=Bearer private", window, cx)
            });
        })
    });
    click(w, "tools-save");
    w.run_until_parked();
    assert!(w.debug_bounds("tools-error").is_some());
    assert!(Config::read(root.path()).unwrap().mcp_servers.is_empty());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.tools
                .editor
                .as_ref()
                .unwrap()
                .headers
                .update(cx, |v, cx| {
                    v.set_value("Authorization=Bearer ${HOME}", window, cx)
                });
        })
    });
    click(w, "tools-save");
    w.run_until_parked();
    click(w, "tools-project-0");
    w.run_until_parked();
    click(w, "tools-allow-acp");
    w.run_until_parked();
    assert!(
        Config::read(root.path())
            .unwrap()
            .effective(Some(&id))
            .allow_acp_servers
    );
    click(w, "tools-switch-demo");
    w.run_until_parked();
    let config = Config::read(root.path()).unwrap();
    assert!(config.effective(None).servers["demo"].enabled);
    assert!(!config.effective(Some(&id)).servers["demo"].enabled);
    click(w, "tools-reset-demo");
    w.run_until_parked();
    assert!(
        Config::read(root.path())
            .unwrap()
            .effective(Some(&id))
            .servers["demo"]
            .enabled
    );
    click(w, "tools-allow-acp");
    w.run_until_parked();
    assert!(
        !Config::read(root.path())
            .unwrap()
            .effective(Some(&id))
            .allow_acp_servers
    );
    click(w, "tools-all");
    w.run_until_parked();
    click(w, "tools-remove-demo");
    click(w, "tools-confirm-demo");
    w.run_until_parked();
    assert!(Config::read(root.path()).unwrap().mcp_servers.is_empty());
}

#[gpui::test]
fn hidden_skills_can_be_restored_in_one_project_and_reapply_on_reset(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1440.), px(980.)));
    let id = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(root.path().join("spaces.json"));
            s.open_panel(Panel::Tools, window, cx);
            space_id(&s.spaces[0].project.root)
        })
    });
    w.run_until_parked();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.tools.skill.as_ref().unwrap().update(cx, |input, cx| {
                input.set_value("bake", window, cx);
            });
        });
    });
    w.run_until_parked();
    click(w, "tools-hide");
    w.run_until_parked();
    let check = |w: &gpui::VisualTestContext, hidden| {
        let config = Config::read(root.path()).unwrap();
        assert!(config.disabled_skills.contains("bake"));
        assert_eq!(
            config.effective(Some(&id)).disabled_skills.contains("bake"),
            hidden
        );
        shell.read_with(w, |_, cx| {
            let rules = cx.global::<super::HiddenSkills>();
            assert_eq!(rules.hidden(&id, "bake"), hidden);
            assert!(rules.hidden("another", "bake"));
        });
    };
    check(w, true);
    click(w, "tools-project-0");
    w.run_until_parked();
    click(w, "tools-skill-bake");
    w.run_until_parked();
    check(w, false);
    click(w, "tools-skill-bake");
    w.run_until_parked();
    check(w, true);
}
