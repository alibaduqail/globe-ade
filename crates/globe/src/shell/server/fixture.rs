//! Drive the native controls, with a real client command queue and scripted replies.
use crate::shell::{
    server::{Link, Server, Target},
    tests::{click, setup},
};
use async_channel::Receiver;
use gpui::{Entity, Task, TestAppContext, VisualTestContext, px, size};
use std::sync::Arc;
use t3_client::{
    Command, Config, Connection, Event, ModelSelection, Project, Shell, Thread, ThreadSummary,
};

pub(super) fn config(write: bool) -> Config {
    Config {
        environment_id: "fixture".into(),
        label: "Example".into(),
        server_version: "0.1.18".into(),
        can_operate: true,
        can_read_files: true,
        can_write_files: write,
        can_read_git: false,
        can_read_issues: false,
        can_edit_issues: false,
        can_write_git: false,
        can_upload_images: false,
        can_upload_files: false,
        can_upload_answers: false,
        can_use_terminal: true,
        threads: Default::default(),
        providers: vec![],
    }
}

pub(super) fn listing(branch: &str) -> Shell {
    Shell {
        projects: vec![Arc::new(Project {
            id: "project".into(),
            title: "Project".into(),
            workspace_root: "/server/project".into(),
            tracked_folders: Vec::new(),
            default_model_selection: None,
            default_thread_env_mode: None,
            archived_at: None,
        })],
        threads: vec![Arc::new(ThreadSummary {
            id: "thread".into(),
            project_id: "project".into(),
            title: "Thread".into(),
            status: "idle".into(),
            branch: Some(branch.into()),
            worktree_path: None,
            active_run_id: None,
            active_provider_thread_id: None,
            latest_run_stop_requested: false,
            updated_at: String::new(),
            model_selection: ModelSelection::new("fixture", "example"),
            runtime_mode: "approval-required".into(),
            interaction_mode: "default".into(),
            last_error: None,
            placement: Default::default(),
        })],
    }
}

pub(super) fn detail() -> Thread {
    Thread {
        id: "thread".into(),
        history: Default::default(),
        sessions: Default::default(),
        queue: vec![],
        messages: vec![],
        activity: vec![],
        checkpoints: vec![],
        questions: vec![],
        approvals: vec![],
    }
}

pub(super) struct Fixture<'a> {
    pub(super) server: Entity<Server>,
    pub(super) w: &'a mut VisualTestContext,
    pub(super) commands: Receiver<Command>,
}

impl<'a> Fixture<'a> {
    pub(super) fn new(cx: &'a mut TestAppContext, write: bool) -> Self {
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(920.), px(640.)));
        w.simulate_input("Local draft");
        w.simulate_keystrokes("secondary-shift-h");
        w.run_until_parked();
        let server = shell.read_with(w, |s, _| s.server_view().unwrap());
        let (client, commands) = Connection::fixture();
        w.update(|window, cx| {
            server.update(cx, |s, cx| {
                s.link = Some(Link {
                    client,
                    _reader: Task::ready(()),
                });
                s.selected = Some(Target::Thread("thread".into()));
                s.draft
                    .update(cx, |d, cx| d.set_value("Remote draft", window, cx));
                s.receive(Event::Config(config(write)), window, cx);
                s.receive(Event::Shell(listing("main")), window, cx);
                s.receive(Event::Thread(detail()), window, cx);
            });
        });
        w.run_until_parked();
        Self {
            server,
            w,
            commands,
        }
    }

    pub(super) fn event(&mut self, event: Event) {
        self.w.update(|window, cx| {
            self.server.update(cx, |s, cx| s.receive(event, window, cx));
        });
        self.w.run_until_parked();
    }

    pub(super) fn click(&mut self, id: &'static str) {
        click(self.w, id);
        self.w.run_until_parked();
    }

    pub(super) fn replace(&mut self, text: &str) {
        self.w.simulate_keystrokes("secondary-a");
        self.w.simulate_input(text);
        self.w.run_until_parked();
    }

    pub(super) fn assert_visible(&mut self, id: &'static str) {
        assert!(self.w.debug_bounds(id).is_some(), "missing {id}");
    }
}
