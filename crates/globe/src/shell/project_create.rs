use super::{Origin, Project, Settings, Shell};
use crate::spaces::Profile;
use globe_core::readable::visible;
use globe_engine::engine::cli::project_create::Registration;
use gpui::{App, Context, PromptLevel, Window};
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, Instant},
};

const EXPIRED: &str = "The request expired or the requesting chat changed.";
const REVIEW_TIME: Duration = Duration::from_secs(270);

impl Shell {
    fn registration_roots(&self) -> impl Iterator<Item = &Path> {
        self.spaces
            .iter()
            .map(|space| &space.project)
            .chain(&self.unavailable_scratch)
            .chain(&self.removed)
            .map(|project| project.root.as_path())
    }

    fn registration_caller(
        &self,
        request: &Registration,
        thread: &str,
        window: &Window,
        cx: &App,
    ) -> bool {
        let project = &self.spaces[self.active].project;
        window.is_window_active()
            && self.welcome.is_none()
            && self.profile.is_none()
            && self.panel.is_none()
            && self.project_change.is_none()
            && !self.unread.holds_the_only_copy()
            && project.root == request.caller_root()
            && project.name() == request.caller_name
            && self
                .chat_in_front(window, cx)
                .is_some_and(|chat| chat.read(cx).id() == thread)
            && self
                .engine
                .thread(thread)
                .is_some_and(|handle| request.current(&handle))
    }

    pub(super) fn confirm_project_create(
        &mut self,
        id: String,
        thread: String,
        request: Registration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.clone();
        self.review_registration(id.clone(), thread, request, window, cx, move |result| {
            engine.answer_desktop_tool(id, result);
        });
    }

    fn review_registration(
        &mut self,
        id: String,
        thread: String,
        request: Registration,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        if self.forge_prompt.is_some() || !self.registration_caller(&request, &thread, window, cx) {
            return reply(Err(
                "Bring the requesting chat to the front and finish any open review.".into(),
            ));
        }
        if Origin::of(request.root(), cx) != Origin::Project
            || self.registration_roots().any(|root| root == request.root())
        {
            return reply(Err(
                "This folder is already in use. Choose another project folder.".into(),
            ));
        }
        let summary = self.focused_chat(window, cx).read(cx).summary();
        let caller = format!(
            "{} · {} · {}",
            request.caller_name,
            summary.model.provider.name(),
            summary.title
        );
        let mut details = format!(
            "Requested by {}\nChat ID  {}\nFrom  {}\n\nProject  {}\nFolder  {:?}",
            visible(&caller).replace(['\n', '\t'], " "),
            visible(&thread).replace(['\n', '\t'], " "),
            visible(&request.caller_root().to_string_lossy()).replace(['\n', '\t'], " "),
            request.title,
            request.root(),
        );
        if request.requested != request.root() {
            details.push_str(&format!("\nRequested path  {:?}", request.requested));
        }
        details.push_str("\n\nOrbit will add this folder to your projects. Files stay in place and no scripts will run.");
        self.forge_prompt = Some(id.clone());
        let started = Instant::now();
        let answer = window.prompt(
            PromptLevel::Warning,
            "Register this local project?",
            Some(&details),
            &["Cancel", "Register"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let checked = if crate::ui::prompt_choice(answer, cx).await == Some(1) {
                cx.background_executor()
                    .spawn(async move {
                        request.recheck()?;
                        let workspace = crate::environment::inherited_workspace(request.root());
                        Ok((request, workspace))
                    })
                    .await
            } else {
                Err("The user declined project registration.".to_owned())
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    return reply(Err(EXPIRED.into()));
                }
                shell.forge_prompt = None;
                let (request, inherited_workspace) = match checked {
                    Ok(checked) => checked,
                    Err(error) => return reply(Err(error)),
                };
                if started.elapsed() >= REVIEW_TIME
                    || !shell.registration_caller(&request, &thread, window, cx)
                {
                    return reply(Err(EXPIRED.into()));
                }
                let project = Project {
                    root: request.root().to_owned(),
                    profile: Profile {
                        name: request.title.clone(),
                        inherited_workspace,
                        ..shell.initial_profile(cx)
                    },
                    theme: shell.free_theme(),
                    last_thread: None,
                    groups: Default::default(),
                    snoozed: Default::default(),
                    used_ms: 0,
                    instructions: None,
                };
                let reviewed = match serde_json::to_value(&request) {
                    Ok(value) => value,
                    Err(error) => return reply(Err(error.to_string())),
                };
                let engine = shell.engine.clone();
                let registration = request.clone();
                let guard = move |settings: &Settings| -> Result<(), String> {
                    request.available(
                        settings
                            .projects
                            .iter()
                            .chain(&settings.removed)
                            .map(|p| p.root.as_path()),
                    )?;
                    request.recheck()?;
                    if started.elapsed() >= REVIEW_TIME
                        || settings
                            .projects
                            .get(settings.active)
                            .is_none_or(|project| {
                                project.root != request.caller_root()
                                    || project.name() != request.caller_name
                            })
                        || engine
                            .thread(&thread)
                            .is_none_or(|handle| !request.current(&handle))
                    {
                        return Err(EXPIRED.into());
                    }
                    Ok(())
                };
                shell.register_reviewed_project(
                    project,
                    Some(registration),
                    window,
                    cx,
                    guard,
                    move |result| {
                        reply(result.map(|()| reviewed));
                    },
                );
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        chat::{State, tests::wait_for},
        shell::tests::setup,
        spaces::Settings,
    };
    use globe_core::runtime::Permissions;
    use globe_engine::{engine::cli::project_create::ProjectCreate, thread::Action};
    use gpui::TestAppContext;
    use serde_json::json;
    use std::{fs, sync::mpsc::sync_channel};

    #[gpui::test]
    fn registration_saves_only_the_reviewed_folder_and_preserves_the_calling_chat(
        cx: &mut TestAppContext,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        let profile = temp.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let file = profile.join("spaces.json");
        let provider = temp.path().join("provider");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        let init = json!({"type":"system","subtype":"init","session_id":"fixture",
                          "cwd":source,"model":"claude-haiku-5-5","tools":[]});
        globe_testing::script(
            &provider,
            &format!(
                "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{init}'\nwhile IFS= read -r line; do :; done\n"
            ),
        );
        cx.executor().allow_parking();
        let (shell, w) = setup(cx);
        w.update(|window, cx| {
            cx.set_reduce_motion(true);
            shell.update(cx, |s, cx| {
                s.use_storage(profile, window, cx);
                s.preferences = Some(file.clone());
                s.open_folders(vec![source], window, cx);
            });
        });
        w.run_until_parked();
        let chat = w.update(|window, cx| shell.read(cx).focused_chat(window, cx));
        let handle = w.read(|cx| shell.read(cx).engine.thread(chat.read(cx).id()).unwrap());
        handle
            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
            .unwrap();
        wait_for(w, "the selected project and permissions", |_| {
            let root = handle.read(|t| {
                (t.record().permissions == Permissions::Bypass).then(|| t.record().project.clone())
            });
            root.is_some_and(|root| handle.engine().spaces().iter().any(|s| s.root == root))
        });
        w.simulate_input("Start fixture");
        w.update(|window, cx| chat.update(cx, |chat, cx| chat.submit_to(provider, window, cx)));
        wait_for(w, "the requesting agent", |_| {
            handle.read(|t| {
                t.state() == State::Running && t.record().session.turn_open() && t.agent().is_some()
            })
        });
        let request = |path: &std::path::Path| {
            serde_json::from_value::<ProjectCreate>(json!({
                "title":"Reviewed project","workspaceRoot":path
            }))
            .unwrap()
            .prepare(&handle)
        };
        let count = w.read(|cx| shell.read(cx).spaces.len());
        let original = temp.path().join("original");
        let config = target.join("t3.json");
        let contents = r#"{"defaultThreadEnvMode":"local","scripts":[{"name":"Setup","command":"touch ran","runOnWorktreeCreate":true}]}"#;
        for case in [
            "wrong chat",
            "cancel",
            "expired",
            "replaced",
            "register",
            "permissions changed",
        ] {
            let (reply, answer) = sync_channel(1);
            let proposed_root = if case == "permissions changed" {
                &original
            } else {
                &target
            };
            let proposal = request(proposed_root).unwrap();
            let reviewed = serde_json::to_value(&proposal).unwrap();
            w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let thread = if case == "wrong chat" {
                        "other"
                    } else {
                        handle.id()
                    };
                    s.review_registration(
                        case.into(),
                        thread.into(),
                        proposal,
                        window,
                        cx,
                        move |result| {
                            reply.try_send(result).unwrap();
                        },
                    );
                    if case == "expired" {
                        s.forge_prompt = None;
                    }
                });
            });
            if case == "wrong chat" {
                assert!(!w.has_pending_prompt());
            } else {
                assert!(w.has_pending_prompt(), "{case}");
                assert!(answer.try_recv().is_err());
                if case == "replaced" {
                    fs::rename(&target, &original).unwrap();
                    fs::create_dir(&target).unwrap();
                    fs::write(&config, contents).unwrap();
                }
                if case == "permissions changed" {
                    handle
                        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
                        .unwrap();
                    wait_for(w, "permission change", |_| {
                        handle.read(|t| t.record().permissions == Permissions::Manual)
                    });
                }
                w.simulate_prompt_answer(if case == "cancel" {
                    "Cancel"
                } else {
                    "Register"
                });
                w.run_until_parked();
            }
            let mut result = None;
            wait_for(w, "registration response", |_| {
                result = answer.try_recv().ok();
                result.is_some()
            });
            let result = result.unwrap();
            if case == "register" {
                assert_eq!(result.unwrap(), reviewed);
                let saved = Settings::load(&file).unwrap();
                let project = saved
                    .projects
                    .iter()
                    .find(|p| p.name() == "Reviewed project")
                    .unwrap();
                assert_eq!(project.root, target.canonicalize().unwrap());
                assert!(request(&target).is_err());
            } else {
                assert!(result.is_err(), "{case}");
            }
            w.update(|window, cx| {
                let s = shell.read(cx);
                assert_eq!(
                    s.spaces.len(),
                    count + usize::from(matches!(case, "register" | "permissions changed"))
                );
                assert_eq!(s.focused_chat(window, cx).read(cx).id(), handle.id());
            });
        }
        assert_eq!(fs::read_to_string(&config).unwrap(), contents);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
        w.update(|_, cx| shell.update(cx, |s, cx| s.shutdown(cx)));
    }
}
