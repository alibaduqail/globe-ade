//! A test board with two tasks and an open decision.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::{Agent, Board, Fact, Seat, Seen, Step, TaskId, Team, Who};
use crate::{accounts::Provider, models::Model};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

pub struct Scene {
    pub board: Board,
    folder: TempDir,
    threads: usize,
}

fn seat(name: &str, title: &str, provider: Provider, model: &str) -> Seat {
    Seat {
        name: name.into(),
        title: title.into(),
        model: Model {
            provider,
            id: Some(model.into()),
            backend: None,
        },
        ..Seat::default()
    }
}

impl Default for Scene {
    fn default() -> Self {
        let folder = tempdir().unwrap();
        let mut scene = Self {
            board: Board::open(folder.path(), "space-1").unwrap(),
            folder,
            threads: 0,
        };
        scene.team();
        scene
    }
}

impl Scene {
    fn team(&mut self) {
        use Provider::{Claude, Codex};
        let team = Team {
            main: seat("main", "Orchestrator", Claude, "claude-opus-5-6"),
            seats: vec![
                seat("builder", "", Claude, "claude-sonnet-5-6"),
                seat("codex-pr-tester", "PR tester", Codex, "gpt-6.1-terra"),
            ],
            ..Team::default()
        };
        self.board.set_team(team, "sam", true).unwrap();
    }

    /// Two tasks, a mention of the user in the second one, and a question.
    pub fn at_work() -> Self {
        let mut scene = Self::default();
        scene.says(None, "Add a dark mode toggle, and test it.");
        scene.runs();
        let assign = |seat: &str, title: &str, text: &str| json!({"clientRequestId": seat, "seat": seat, "title": title, "text": text});
        let build = "Add a toggle to the settings. Keep what the user picked.";
        scene.does(
            Agent::Main,
            "task_assign",
            assign("builder", "Add a dark mode toggle", build),
        );
        let test = "Test the toggle with both settings of the system.";
        scene.does(
            Agent::Main,
            "task_assign",
            assign("codex-pr-tester", "Test the toggle", test),
        );
        scene.runs();
        scene.sees(Seen::Placed {
            task: TaskId(4),
            branch: "globe/add-a-dark-mode".into(),
            folder: "/projects/paper-planes".into(),
        });
        scene.does(
            Agent::Task(TaskId(5)),
            "board_post",
            json!({"text": "@sam Should the test cover the setting of the system too?"}),
        );
        scene.does(
            Agent::Main,
            "ask_user",
            json!({"text": "Which color should the toggle have?", "options": ["Violet", "Blue"]}),
        );
        scene
    }

    /// The same board after a restart of the host.
    pub fn restart(&mut self) {
        self.board = Board::open(self.folder.path(), "space-1").unwrap();
        self.team();
    }

    pub fn says(&mut self, task: Option<TaskId>, text: &str) {
        let id = format!("window-{}", self.board.state().last);
        let fact = Fact::Posted {
            task,
            text: text.into(),
            needs_user: false,
            reply: None,
        };
        self.board.user(&id, fact).unwrap();
    }

    pub fn does(&mut self, who: Agent, tool: &str, arguments: Value) {
        self.board.call(Who::Agent(who), tool, &arguments).unwrap();
    }

    pub fn sees(&mut self, seen: Seen) {
        self.board.see(seen).unwrap();
    }

    /// Carries out the steps that there are, without the alerts.
    pub fn runs(&mut self) {
        for step in self.board.steps().unwrap() {
            let (Step::Start { change, .. } | Step::Prompt { change, .. }) = step else {
                continue;
            };
            self.threads += 1;
            let thread = format!("thread-{}", self.threads);
            self.sees(Seen::Done { change, thread });
        }
    }
}
