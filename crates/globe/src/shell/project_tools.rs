use super::{Model, Project, Shell};
use globe_core::readable::visible;
use globe_engine::engine::{cli::project_update::Edit, space_id};
use gpui::{App, Context, PromptLevel, Window};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(super) fn matches_project(request: &Edit, project: &Project) -> bool {
    let profile = &project.profile;
    request.project == space_id(&project.root)
        && request.before == project.name()
        && request.model.as_ref().is_none_or(|change| {
            change.before == profile.model
                && profile.starts_on() == profile.starts_on_for(change.after.provider)
        })
}

fn current(request: &Edit, shell: &Shell, thread: &str, window: &Window, cx: &App) -> bool {
    window.is_window_active()
        && shell.welcome.is_none()
        && shell.profile.is_none()
        && shell.project_change.is_none()
        && !shell.unread.holds_the_only_copy()
        && matches_project(request, &shell.spaces[shell.active].project)
        && shell
            .chat_in_front(window, cx)
            .is_some_and(|chat| chat.read(cx).id() == thread)
}

fn model_label(model: &Model) -> String {
    let provider = model.provider.name();
    let id = visible(model.id.as_deref().unwrap_or("CLI default"));
    match &model.backend {
        Some(backend) => format!("{provider} ({}) · {id}", visible(backend)),
        None => format!("{provider} · {id}"),
    }
}

impl Shell {
    pub(super) fn confirm_project_update(
        &mut self,
        id: String,
        thread: String,
        request: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        if self.forge_prompt.is_some() || !current(&request, self, &thread, window, cx) {
            return reply(Err(
                "Check the current project and permissions, then bring the requesting chat to the front.".into(),
            ));
        }
        self.forge_prompt = Some(id.clone());
        let mut details = format!(
            "Project  {:?}\nFolder  {:?}",
            request.before, self.spaces[self.active].project.root
        );
        if let Some(title) = &request.title {
            details.push_str(&format!(
                "\n\nRename this project to {title:?}. The folder will stay in place."
            ));
        }
        let (prompt, action) = if let Some(change) = &request.model {
            details.push_str(&format!(
                "\n\nChange the default model for new threads and chats using the project default.\nCurrent  {}\nNew  {}",
                model_label(&change.before),
                model_label(&change.after)
            ));
            ("Update project?", "Save changes")
        } else {
            ("Rename project?", "Rename")
        };
        let started = Instant::now();
        let answer = window.prompt(
            PromptLevel::Warning,
            prompt,
            Some(&details),
            &["Cancel", action],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let accepted = crate::ui::prompt_choice(answer, cx).await == Some(1);
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    return reply(Err("The project request expired.".into()));
                }
                shell.forge_prompt = None;
                if !accepted {
                    return reply(Err("The project change was declined.".into()));
                }
                if started.elapsed() >= Duration::from_secs(300)
                    || !current(&request, shell, &thread, window, cx)
                {
                    return reply(Err(
                        "The request expired or the active project changed.".into()
                    ));
                }
                shell.save_project_change(
                    super::project_save::Change::Update(Box::new(request)),
                    window,
                    cx,
                    move |result| {
                        reply(result.map(|()| json!({"approved":true})));
                    },
                );
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Edit, Model, space_id};
    use crate::{accounts::Provider, shell::tests::setup};
    use globe_core::runtime::Permissions;
    use globe_engine::engine::cli::project_update::ModelChange;
    use gpui::TestAppContext;
    use std::sync::mpsc::sync_channel;

    #[gpui::test]
    fn a_project_rename_requires_the_original_title_chat_and_consent(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        let storage = tempfile::tempdir().unwrap();
        let file = storage.path().join("spaces.json");
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.use_storage(storage.path().to_owned(), window, cx);
                s.preferences = Some(file.clone());
                s.save();
            })
        });
        w.run_until_parked();
        w.simulate_input("Preserve this chat");
        for case in [
            "other project",
            "permission change",
            "stale model",
            "cancel",
            "expired",
            "edited",
            "changed chat",
            "failed save",
            "allow",
        ] {
            if case == "failed save" {
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(&file).unwrap();
            }
            let (reply, answer) = sync_channel(1);
            let before = w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
                    let project = &mut s.spaces[s.active].project;
                    if case == "permission change" {
                        project.profile.permissions = Permissions::Plan;
                    }
                    let before = project.name();
                    let request = Edit {
                        project: if case == "other project" {
                            "other".into()
                        } else {
                            space_id(&project.root)
                        },
                        before: before.clone(),
                        title: Some("Reviewed name".into()),
                        model: matches!(case, "permission change" | "stale model").then(|| {
                            ModelChange {
                                id: uuid::Uuid::new_v4(),
                                before: project.profile.model.clone(),
                                after: Model {
                                    provider: Provider::Codex,
                                    ..Default::default()
                                },
                            }
                        }),
                    };
                    s.confirm_project_update(
                        case.into(),
                        thread,
                        request,
                        window,
                        cx,
                        move |result| {
                            reply.try_send(result).unwrap();
                        },
                    );
                    match case {
                        "permission change" => {
                            s.spaces[s.active].project.profile.permissions = Permissions::Manual
                        }
                        "stale model" => {
                            s.spaces[s.active].project.profile.model.id =
                                Some("chosen-by-user".into())
                        }
                        "expired" => s.forge_prompt = None,
                        "edited" => s.spaces[s.active].project.profile.name = "User edit".into(),
                        "changed chat" => s.new_thread(window, cx),
                        _ => (),
                    }
                    before
                })
            });
            if matches!(case, "other project" | "permission change") {
                assert!(!w.has_pending_prompt());
            } else {
                assert!(w.has_pending_prompt(), "{case}");
                assert!(answer.try_recv().is_err());
                w.simulate_prompt_answer(match case {
                    "cancel" => "Cancel",
                    "stale model" => "Save changes",
                    _ => "Rename",
                });
                w.run_until_parked();
            }
            let result = answer.try_recv().unwrap();
            if case == "failed save" {
                std::fs::remove_dir(&file).unwrap();
            }
            if result.is_ok() {
                let settings = crate::spaces::Settings::load(&file).unwrap();
                assert_eq!(settings.projects[settings.active].name(), "Reviewed name");
                assert_eq!(
                    settings.projects[settings.active]
                        .profile
                        .model
                        .id
                        .as_deref(),
                    Some("chosen-by-user")
                );
                assert_eq!(
                    shell.read_with(w, |s, _| s.engine.spaces()[s.active].name.clone()),
                    "Reviewed name"
                );
            }
            let expected = match case {
                "allow" => "Reviewed name",
                "edited" => "User edit",
                _ => &before,
            };
            assert_eq!(result.is_ok(), case == "allow", "{case}: {result:?}");
            w.update(|_, cx| {
                shell.read_with(cx, |s, _| {
                    assert_eq!(s.spaces[s.active].project.name(), expected, "{case}");
                })
            });
        }
    }
}
