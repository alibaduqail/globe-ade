use super::{Origin, Project, Settings, Shell, Space, project_save::Change};
use crate::chat::State;
use globe_engine::engine::{cli::project_delete::Deletion, space_id};
use gpui::{App, Context, PromptLevel, Window};
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, Instant},
};

const EXPIRED: &str = "The request expired or the project changed. Review it again.";
const REVIEW_TIME: Duration = Duration::from_secs(270);

pub(super) struct ReviewedDeletion {
    pub(super) request: Deletion,
    pub(super) copies: Vec<String>,
    target: Project,
    started: Instant,
}

impl ReviewedDeletion {
    pub(super) fn include(
        &self,
        snapshot: &mut Settings,
        visible: &mut usize,
        first: bool,
    ) -> Result<(), String> {
        let root = &self.request.root;
        let index = snapshot.projects[..*visible]
            .iter()
            .position(|p| p.root == *root);
        if first
            && (self.started.elapsed() >= REVIEW_TIME
                || index
                    .is_none_or(|i| snapshot.projects[i] != self.target || i == snapshot.active)
                || snapshot.projects.get(snapshot.active).is_none_or(|p| {
                    p.root != self.request.caller_root() || p.name() != self.request.caller_name
                })
                || snapshot.removed.iter().any(|p| p.root == *root))
        {
            return Err(EXPIRED.into());
        }
        // Until the window has handled the receipt, later saves still contain the old sidebar.
        if let Some(i) = index {
            snapshot.projects.remove(i);
            *visible -= 1;
            if snapshot.active > i {
                snapshot.active -= 1;
            }
            snapshot.active = snapshot.active.min(visible.saturating_sub(1));
        }
        snapshot.removed.retain(|p| p.root != *root);
        Ok(())
    }
}

impl Shell {
    fn deletion_target(
        &self,
        request: &Deletion,
        thread: &str,
        window: &Window,
        cx: &App,
    ) -> Result<&Space, &'static str> {
        let caller = &self.spaces[self.active];
        if !window.is_window_active()
            || self.welcome.is_some()
            || self.importing.is_some()
            || self.profile.is_some()
            || self.panel.is_some()
            || self.question.is_some()
            || self.overlaid()
            || self.server_view().is_some()
            || self.forge_prompt.is_some()
            || self.project_change.is_some()
            || self.unread.holds_the_only_copy()
            || caller.origin != Origin::Project
            || caller.project.root != request.caller_root()
            || caller.project.name() != request.caller_name
            || self
                .chat_in_front(window, cx)
                .is_none_or(|chat| chat.read(cx).id() != thread)
            || self
                .engine
                .thread(thread)
                .is_none_or(|handle| !request.current(&handle))
        {
            return Err(
                "Bring the requesting project chat to the front and finish any open review.",
            );
        }
        let mut matching = self
            .spaces
            .iter()
            .filter(|s| s.project.root == request.root);
        let target = matching.next().ok_or(EXPIRED)?;
        if target.id() == caller.id()
            || target.origin != Origin::Project
            || target.project.name() != request.title
            || matching.next().is_some()
            || self
                .removed
                .iter()
                .chain(&self.unavailable_scratch)
                .any(|p| p.root == request.root)
            || self.unread.unlisted.contains_key(&request.root)
        {
            return Err(EXPIRED);
        }
        if !self.engine.service_ready(&space_id(&request.root)) {
            return Err("Wait for Globe to load this project’s threads before deleting it.");
        }
        if target.threads.iter().any(|chat| self.popped(chat)) {
            return Err("Bring this project’s thread windows back before deleting it.");
        }
        let board = target.board.read(cx);
        if !target.project.profile.board.drafts.is_empty()
            || board.saving_memory()
            || board.state().is_some_and(|s| !s.running.is_empty())
            || target.threads.iter().any(|chat| {
                let chat = chat.read(cx);
                chat.workspace_locked(cx).is_some()
                    || chat.with_summary(|s| {
                        s.at_work
                            || s.commands
                            || s.state == State::Saving
                            || s.unsaved
                            || s.queued > 0
                            || s.goes_on_ms.is_some()
                    })
                    || !chat.stash_draft(cx).is_ok_and(|draft| draft.is_blank())
            })
        {
            return Err(
                "Finish work and save or clear unsent drafts in this project before deleting it.",
            );
        }
        Ok(target)
    }

    pub(super) fn confirm_project_delete(
        &mut self,
        id: String,
        thread: String,
        request: Deletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.clone();
        self.review_deletion(id.clone(), thread, request, window, cx, move |result| {
            engine.answer_desktop_tool(id, result);
        });
    }

    fn review_deletion(
        &mut self,
        id: String,
        thread: String,
        request: Deletion,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let (target_id, target) = match self.deletion_target(&request, &thread, window, cx) {
            Ok(space) => (space.id(), space.project.clone()),
            Err(error) => return reply(Err(error.into())),
        };
        let summary = self.focused_chat(window, cx).read(cx).summary();
        let caller = format!(
            "{} · {} · {}",
            request.caller_name,
            summary.model.provider.name(),
            summary.title
        );
        let details = deletion_details(
            &caller,
            &thread,
            request.caller_root(),
            &request.title,
            &request.root,
            request.count,
        );
        self.forge_prompt = Some(id.clone());
        let started = Instant::now();
        let answer = window.prompt(
            PromptLevel::Warning,
            "Permanently delete this project from Globe?",
            Some(&details),
            &["Cancel", "Delete"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let accepted = crate::ui::prompt_choice(answer, cx).await == Some(1);
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    return reply(Err(EXPIRED.into()));
                }
                shell.forge_prompt = None;
                if !accepted {
                    return reply(Err("The user declined project deletion.".into()));
                }
                let space = match shell.deletion_target(&request, &thread, window, cx) {
                    Ok(space) => space,
                    Err(error) => return reply(Err(error.into())),
                };
                if started.elapsed() >= REVIEW_TIME
                    || space.id() != target_id
                    || space.project != target
                {
                    return reply(Err(EXPIRED.into()));
                }
                let reviewed = match serde_json::to_value(&request) {
                    Ok(value) => value,
                    Err(error) => return reply(Err(error.to_string())),
                };
                let copies = space
                    .threads
                    .iter()
                    .map(|chat| chat.read(cx).id().to_owned())
                    .collect();
                shell.save_project_change(
                    Change::Delete(Box::new(ReviewedDeletion {
                        request,
                        copies,
                        target,
                        started,
                    })),
                    window,
                    cx,
                    move |result| reply(result.map(|()| reviewed)),
                );
            });
        })
        .detach();
    }
}

fn deletion_details(
    caller: &str,
    thread: &str,
    source: &Path,
    title: &str,
    root: &Path,
    count: usize,
) -> String {
    format!(
        "Project  {title:?}\nFolder  {root:?}\nThreads including archived  {count}\n\n\
         This permanently removes the project and its threads from Globe. \
         The project folder and all worktrees stay on disk. You can’t undo this.\n\n\
         Requested by  {caller:?}\nChat ID  {thread:?}\nFrom  {source:?}"
    )
}

#[test]
fn review_identifies_both_folders_and_counts_archived_threads() {
    let details = deletion_details(
        "Source · Claude · Review\nFolder  /other",
        "requesting-chat",
        Path::new("/work/source"),
        "History",
        Path::new("/work/old project"),
        3,
    );
    assert!(details.contains("requesting-chat"));
    assert!(details.contains("/work/source"));
    assert!(details.contains("History"));
    assert!(details.contains("/work/old project"));
    assert!(!details.contains("\nFolder  /other"));
    assert!(details.contains("Threads including archived  3"));
    assert!(details.contains("permanently"));
    assert!(details.contains("worktrees stay on disk"));
}

#[cfg(test)]
mod tests {
    use crate::{
        chat::{State, tests::wait_for},
        history::{History, Record, Visibility},
        shell::{Origin, tests::setup},
        spaces::Settings,
    };
    use globe_core::{
        runtime::Permissions,
        session::{Command, Event, Outcome},
    };
    use globe_engine::{
        engine::{cli::project_delete::ProjectDelete, space_id},
        thread::Action,
    };
    use gpui::TestAppContext;
    use serde_json::json;
    use std::{fs, sync::mpsc::sync_channel};

    #[gpui::test]
    fn only_a_confirmed_deletion_forgets_the_project_and_its_archived_threads(
        cx: &mut TestAppContext,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let source = base.join("source");
        let target = base.join("target");
        let profile = base.join("profile");
        for path in [&source, &target, &profile] {
            fs::create_dir(path).unwrap();
        }
        let file = profile.join("spaces.json");
        fs::write(target.join("keep"), "local changes").unwrap();
        let history = History::new(profile.clone());
        let mut archived = Record::new(target.clone());
        archived
            .session
            .apply(Event::Sent(Command::Prompt("Old".into())));
        archived.session.apply(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
        archived.visibility = Visibility::Archived;
        history.save(&archived).unwrap();
        let provider = base.join("provider");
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
                s.open_folders(vec![target.clone(), source.clone()], window, cx);
            });
        });
        w.run_until_parked();
        let chat = w.update(|window, cx| shell.read(cx).focused_chat(window, cx));
        let handle = w.read(|cx| shell.read(cx).engine.thread(chat.read(cx).id()).unwrap());
        let owner = handle.engine().test_owner();
        handle
            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
            .unwrap();
        wait_for(
            w,
            "the owner to load both projects and the archived thread",
            |_| {
                owner.service_ready(&space_id(&source))
                    && owner.service_ready(&space_id(&target))
                    && handle.engine().service_ready(&space_id(&target))
                    && handle.engine().thread(&archived.id).is_some()
                    && handle.read(|t| t.record().permissions == Permissions::Bypass)
            },
        );
        w.simulate_input("Start fixture");
        w.update(|window, cx| chat.update(cx, |chat, cx| chat.submit_to(provider, window, cx)));
        wait_for(w, "the requesting agent", |_| {
            handle.read(|t| {
                t.state() == State::Running && t.record().session.turn_open() && t.agent().is_some()
            })
        });
        let caller = owner.thread(handle.id()).unwrap();
        let index = w.read(|cx| {
            shell
                .read(cx)
                .spaces
                .iter()
                .position(|s| s.project.root == target)
                .unwrap()
        });
        for case in [
            "wrong chat",
            "welcome caller",
            "scratch",
            "pop-out",
            "cancel",
            "expired",
            "renamed",
            "draft",
            "failed save",
            "delete",
        ] {
            let request = serde_json::from_value::<ProjectDelete>(json!({
                "projectId":space_id(&target), "force":true
            }))
            .unwrap()
            .prepare(&caller)
            .unwrap();
            assert_eq!(request.count, 1);
            let _peer = request.test_peer(&owner).unwrap();
            let reviewed = serde_json::to_value(&request).unwrap();
            let (reply, answer) = sync_channel(1);
            if case == "pop-out" {
                w.update(|window, cx| {
                    shell.update(cx, |s, cx| {
                        let space = &s.spaces[index];
                        let target = space.threads[space.selected].clone();
                        s.popouts.enabled = true;
                        s.toggle_popout(target, window, cx);
                    });
                });
                w.run_until_parked();
                assert_eq!(w.cx.windows().len(), 2);
                w.update(|window, _| window.activate_window());
                w.run_until_parked();
            }
            w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    let active = s.active;
                    match case {
                        "welcome caller" => s.spaces[active].origin = Origin::Welcome,
                        "scratch" => s.spaces[index].origin = Origin::Scratch,
                        "draft" => {
                            s.spaces[index]
                                .project
                                .profile
                                .board
                                .drafts
                                .insert(0, "Keep this draft".into());
                        }
                        _ => {}
                    }
                    let id = if case == "wrong chat" {
                        "other"
                    } else {
                        handle.id()
                    };
                    s.review_deletion(case.into(), id.into(), request, window, cx, move |result| {
                        reply.try_send(result).unwrap();
                    });
                    match case {
                        "welcome caller" => s.spaces[active].origin = Origin::Project,
                        "scratch" => s.spaces[index].origin = Origin::Project,
                        "expired" => s.forge_prompt = None,
                        "renamed" => s.spaces[index].project.profile.name = "New title".into(),
                        "pop-out" => {
                            let space = &s.spaces[index];
                            let id = space.threads[space.selected].entity_id();
                            s.restore_popout(id, true, window, cx);
                        }
                        _ => {}
                    }
                });
            });
            if matches!(
                case,
                "wrong chat" | "welcome caller" | "scratch" | "pop-out" | "draft"
            ) {
                assert!(!w.has_pending_prompt(), "{case}");
            } else {
                assert!(w.has_pending_prompt(), "{case}");
                assert!(answer.try_recv().is_err());
                if case == "failed save" {
                    fs::hard_link(&file, base.join("other")).unwrap();
                }
                w.simulate_prompt_answer(if case == "cancel" { "Cancel" } else { "Delete" });
                w.run_until_parked();
            }
            let mut result = None;
            wait_for(w, "project deletion response", |_| {
                result = answer.try_recv().ok();
                result.is_some()
            });
            if case == "failed save" {
                fs::remove_file(base.join("other")).unwrap();
            }
            let deleted = case == "delete";
            if deleted {
                assert_eq!(result.unwrap().unwrap(), reviewed);
                let saved = Settings::load(&file).unwrap();
                assert_eq!(saved.projects[saved.active].root, source);
                assert!(!saved.projects.iter().any(|p| p.root == target));
            } else {
                let error = result.unwrap().unwrap_err();
                if case == "pop-out" {
                    assert!(error.contains("thread windows"), "{error}");
                }
                if case == "draft" {
                    assert!(error.contains("unsent drafts"), "{error}");
                }
            }
            w.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    assert_eq!(s.focused_chat(window, cx).read(cx).id(), handle.id());
                    assert_eq!(s.spaces.iter().any(|s| s.project.root == target), !deleted);
                    assert!(!s.removed.iter().any(|p| p.root == target));
                    if deleted {
                        s.take_back(window, cx);
                        s.save();
                        s.saver.finish();
                    } else {
                        let profile = &mut s.spaces[index].project.profile;
                        profile.name.clear();
                        profile.board.drafts.clear();
                    }
                });
            });
            w.run_until_parked();
            handle.engine().sync();
            let saved = Settings::load(&file).unwrap();
            assert_eq!(saved.projects[saved.active].root, source);
            assert_eq!(saved.projects.iter().any(|p| p.root == target), !deleted);
            assert!(!saved.removed.iter().any(|p| p.root == target));
            assert_eq!(owner.thread(&archived.id).is_some(), !deleted);
            assert_eq!(handle.engine().thread(&archived.id).is_some(), !deleted);
            assert_eq!(history.load(&target).unwrap().len(), usize::from(!deleted));
            assert_eq!(
                fs::read_to_string(target.join("keep")).unwrap(),
                "local changes"
            );
        }
        w.update(|_, cx| shell.update(cx, |s, cx| s.shutdown(cx)));
    }
}
