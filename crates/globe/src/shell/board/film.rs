//! Pictures of the message board, drawn off screen with the real fonts and
//! views. A made-up host writes what is on it. Run it with `scripts/film-board.sh`.
use super::{
    Place, Side,
    talk::Spot,
    tests::script::{Script, posted},
};
use crate::{
    accounts::Provider,
    models::Model,
    shell::{Shell, Startup, shared, team::TeamEditor},
    spaces::{Profile, Project, Settings},
    theme::Theme,
};
use globe_core::runtime::Permissions;
use globe_engine::board::{
    Agent, By, CloudSeat, CloudStatus, Fact, Maker, Seat, TaskId, TaskState, Team, Told,
};
use gpui::{
    AnyWindowHandle, AppContext as _, Context, Entity, HeadlessAppContext, Window, px, size,
};
use std::{path::PathBuf, sync::Arc};

const MINUTE: u64 = 60_000;

fn seat(title: &str, provider: Provider, id: &str) -> Seat {
    let mut seat = Seat {
        title: title.into(),
        model: Model {
            provider,
            id: Some(id.into()),
            ..Default::default()
        },
        permissions: Permissions::Auto,
        ..Seat::default()
    };
    seat.name = seat.handle();
    seat
}

fn cloud_seats() -> Vec<CloudSeat> {
    [
        (
            Maker::Chatgpt,
            "AAAAAAAAAAAAAAAAAAAAAA",
            "research",
            "Research",
        ),
        (Maker::Grok, "BBBBBBBBBBBBBBBBBBBBBA", "reviews", "Reviewer"),
    ]
    .into_iter()
    .map(|(maker, assistant, name, title)| CloudSeat {
        maker,
        assistant: assistant.into(),
        name: name.into(),
        title: title.into(),
    })
    .collect()
}

fn team() -> Team {
    let mut team = Team {
        seats: vec![
            seat("Sub-agent 1", Provider::Codex, "gpt-5.5-codex"),
            seat("Sub-agent 1", Provider::Claude, "claude-sonnet-5-6"),
            Seat {
                permissions: Permissions::Bypass,
                ..seat("PR tester", Provider::Codex, "gpt-6.1-terra")
            },
        ],
        ..Team::default()
    };
    team.main.model.id = Some("claude-opus-5-6".into());
    team
}

fn moved(task: u64, to: TaskState, text: &str) -> Fact {
    Fact::Moved {
        task: TaskId(task),
        to,
        text: text.into(),
        needs_user: false,
    }
}

fn within(task: u64, text: &str) -> Fact {
    Fact::Posted {
        task: Some(TaskId(task)),
        text: text.into(),
        needs_user: false,
        reply: None,
    }
}

/// A day of work, and the task whose thread is worth a picture.
fn story(script: &mut Script) -> u64 {
    script.now = super::post::now_ms() - 25 * 60 * MINUTE;
    script.team = team();
    script.memory = "# Relay\n\n- Rust, axum and SQLite. No other services.\n- Run `cargo test` \
and `cargo clippy` before you call work done.\n- Ask before anything reaches `main`.\n"
        .into();
    script.add(
        By::User,
        posted(
            "The relay drops phones after 15 seconds on slow links. Fix that, then write a \
             health check I can point my monitor at. Ask me before you merge.",
            false,
        ),
    );
    script.begin(Agent::Main, "main-chat");
    script.add(
        By::Main,
        posted(
            "Two separate jobs, so two tasks:\n\n1. **Slow links.** The write limit is fixed at \
             10 s. It should grow with the size of the message.\n2. **Health check.** `GET \
             /health` that also looks at the database.\n\nThey touch different files, so they can \
             run at the same time.",
            false,
        ),
    );
    let slow = script.assign(
        "codex-sub-agent-1",
        "Let the write limit grow with the message",
    );
    script.start(slow, "builder-chat");
    let health = script.assign(
        "claude-sub-agent-1",
        "Add a health check that looks at the database",
    );
    script.start(health, "health-chat");
    let place = Fact::Placed {
        task: TaskId(health),
        branch: "globe/health-check".into(),
        folder: "/tmp/relay-health".into(),
    };
    script.add(By::Globe, place);
    script.now += 30 * MINUTE;
    let (one, two) = (By::Task(TaskId(slow)), By::Task(TaskId(health)));
    script.add(
        one,
        moved(
            slow,
            TaskState::Ready,
            "The limit is now 10 s plus 1 s for each 32 KiB. 4 new tests, all green.",
        ),
    );
    script.add(
        By::Main,
        moved(slow, TaskState::Done, "Read the diff. Good."),
    );
    script.add(
        two,
        within(
            health,
            "Should it answer `503` when the database is locked, or only when it can't be \
             opened? @main",
        ),
    );
    script.now += 23 * 60 * MINUTE;
    script.add(
        By::Main,
        within(
            health,
            "Only when a read takes longer than 1 second. A lock that clears is normal here.",
        ),
    );
    script.add(
        two,
        within(
            health,
            "Done that way:\n\n```rust\nasync fn health(State(db): State<Db>) -> StatusCode {\n    \
             match timeout(Duration::from_secs(1), db.ping()).await {\n        Ok(Ok(())) => \
             StatusCode::OK,\n        _ => StatusCode::SERVICE_UNAVAILABLE,\n    }\n}\n```\n\n\
             I still have to test it against a locked file.",
        ),
    );
    script.assign("codex-pr-tester", "Describe the health check in the README");
    script.add(
        By::User,
        posted("Nice. How far is the health check?", false),
    );
    script.add(
        By::Main,
        posted(
            "Written, and being tested against a locked database.",
            false,
        ),
    );
    script.add(
        By::Main,
        posted(
            "The slow-link fix is finished and waits on its branch.",
            false,
        ),
    );
    script.add(
        By::Main,
        posted("@sam I need a decision on that one:", true),
    );
    script.add(
        By::Main,
        Fact::Asked {
            text: "Merge **Let the write limit grow with the message** into `main`? 3 files, 4 \
                   new tests."
                .into(),
            options: vec!["Merge it".into(), "Show me the diff first".into()],
        },
    );
    health
}

struct Film {
    cx: HeadlessAppContext,
    shell: Entity<Shell>,
    window: AnyWindowHandle,
    out: PathBuf,
}

impl Film {
    fn open(root: &std::path::Path, out: PathBuf, width: f32, height: f32) -> Self {
        let names = ["Relay", "Globe ADE", "Notes"];
        let projects = names.iter().enumerate().map(|(i, name)| {
            let root = root.join(name);
            std::fs::create_dir_all(&root).unwrap();
            Project {
                root: root.canonicalize().unwrap(),
                theme: Theme::for_space(i),
                profile: Profile {
                    team: (i == 0).then(team),
                    ..Default::default()
                },
                last_thread: None,
                groups: Default::default(),
                used_ms: 0,
                seen: 0,
                instructions: None,
                drafts: Default::default(),
            }
        });
        let settings = Settings {
            projects: projects.collect(),
            username: "sam".into(),
            ..Default::default()
        };
        settings.save(&root.join("spaces.json")).unwrap();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_platform_apple::AppleTextSystem::new()),
            Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        cx.allow_parking();
        cx.update(crate::initialize);
        let startup = Startup::begin(Some(root.join("spaces.json")));
        let mut shell = None;
        let window = cx
            .open_window(size(px(width), px(height)), |window, cx| {
                let made = cx.new(|cx| {
                    let mut made = Shell::new(startup, window, cx);
                    made.host.pretend();
                    made
                });
                shell = Some(made.clone());
                cx.new(|cx| gpui_component::Root::new(made, window, cx))
            })
            .unwrap()
            .into();
        cx.run_until_parked();
        Self {
            cx,
            shell: shell.unwrap(),
            window,
            out,
        }
    }

    fn script(&mut self, space: usize) -> Script {
        let shell = self.shell.clone();
        Script::new(
            self.cx
                .update(|cx| shared(&shell.read(cx).spaces[space].project).id()),
        )
    }

    fn hear(&mut self, told: impl IntoIterator<Item = Told>) {
        for told in told {
            let shell = self.shell.clone();
            self.act(move |_, cx| shell.update(cx, |shell, cx| shell.hear_board(told, cx)));
        }
    }

    fn act(&mut self, act: impl FnOnce(&mut Window, &mut gpui::App)) {
        self.cx
            .update_window(self.window, |_, window, cx| act(window, cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    fn show(&mut self, spot: Spot) {
        let shell = self.shell.clone();
        self.act(move |window, cx| {
            shell.update(cx, |shell, cx| shell.show_talk(spot, window, cx));
        });
    }

    fn side(&mut self, side: Option<Side>) {
        let shell = self.shell.clone();
        self.act(move |window, cx| {
            shell.update(cx, |shell, cx| shell.show_side(side, window, cx));
        });
    }

    fn scroll(&mut self, by: f32) {
        self.act(move |window, cx| {
            let position = gpui::point(window.viewport_size().width - px(200.), px(300.));
            let event = gpui::ScrollEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-by))),
                ..Default::default()
            };
            window.dispatch_event(gpui::PlatformInput::Scroll(event), cx);
        });
    }

    fn team(&mut self, act: impl FnOnce(&mut TeamEditor, &mut Window, &mut Context<TeamEditor>)) {
        let shell = self.shell.clone();
        self.act(move |window, cx| {
            let team = shell.read(cx).profile.as_ref().unwrap().team.clone();
            team.unwrap().update(cx, |team, cx| act(team, window, cx));
        });
    }

    fn take(&mut self, name: &str) {
        // The first frame measures what the second one shows.
        for _ in 0..3 {
            self.act(|window, cx| {
                window.refresh();
                window.simulate_next_frame(cx);
            });
        }
        let picture = self.cx.capture_screenshot(self.window).unwrap();
        picture.save(self.out.join(format!("{name}.png"))).unwrap();
    }
}

#[test]
#[ignore = "writes pictures"]
fn film() {
    let Ok(out) = std::env::var("FILM_OUT").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&out).unwrap();
    for (size, width, height) in [("", 1200., 800.), ("-small", 720., 500.)] {
        let root = tempfile::tempdir().unwrap();
        let mut film = Film::open(root.path(), out.clone(), width, height);
        let mut empty = film.script(1);
        film.hear([empty.board()]);
        let mut script = film.script(0);
        let task = story(&mut script);
        film.hear([script.board()]);
        film.show(Spot::At(Place::Main));
        film.take(&format!("main-chat{size}"));
        film.show(Spot::At(Place::Task(TaskId(task))));
        film.take(&format!("task{size}"));
        let mut other = film.script(2);
        other.now = super::post::now_ms() - 24 * 60 * MINUTE;
        other.add(
            By::Main,
            posted("@sam The notes are sorted. Nothing left to do here.", true),
        );
        film.hear([other.board()]);
        film.show(Spot::Needs);
        film.take(&format!("needs{size}"));
        film.show(Spot::At(Place::Main));
        film.side(None);
        film.side(Some(Side::Tasks));
        film.take(&format!("side{size}"));
        film.side(Some(Side::Task(TaskId(task))));
        film.take(&format!("side-task{size}"));
        film.show(Spot::At(Place::Main));
        let shell = film.shell.clone();
        film.act(move |w, cx| shell.update(cx, |shell, cx| shell.open_profile(w, cx)));
        film.take(&format!("profile{size}"));
        film.scroll(if size.is_empty() { 420. } else { 380. });
        film.take(&format!("team{size}"));
        film.scroll(5000.);
        film.take(&format!("memory{size}"));
        film.team(|team, window, cx| team.type_memory("- Use tabs.\n", window, cx));
        script
            .memory
            .push_str("- The monitor reads `/health` each minute.\n");
        film.hear([script.memory()]);
        film.scroll(5000.);
        film.take(&format!("memory-changed{size}"));
        film.scroll(-5000.);
        film.scroll(if size.is_empty() { 420. } else { 380. });
        film.team(|team, window, cx| team.choose_model(Some(1), window, cx));
        film.take(&format!("team-model{size}"));
        film.team(|team, window, cx| {
            team.close(window, cx);
            team.choose_permissions(Some(1), window, cx);
        });
        film.take(&format!("team-permissions{size}"));
        let shell = film.shell.clone();
        film.act(move |w, cx| {
            shell.update(cx, |shell, cx| {
                shell.select_panel(crate::shell::Panel::Username, w, cx)
            })
        });
        film.take(&format!("name{size}"));
        let shell = film.shell.clone();
        film.act(move |w, cx| shell.update(cx, |shell, cx| shell.close_settings(w, cx)));
        let shell = film.shell.clone();
        let agents = root.path().join("Globe ADE/CLAUDE.md");
        std::fs::write(agents, "Use tabs.").unwrap();
        film.act(move |w, cx| shell.update(cx, |shell, cx| shell.turn_to(1, w, cx)));
        film.take(&format!("empty{size}"));
    }
}

#[test]
#[ignore = "writes pictures"]
fn cloud_assistants() {
    let Ok(out) = std::env::var("FILM_OUT").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&out).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut film = Film::open(root.path(), out, 1200., 1000.);
    let mut script = film.script(0);
    let cloud = cloud_seats();
    script.team.cloud.clone_from(&cloud);
    let now = super::post::now_ms();
    let assistants = cloud
        .iter()
        .enumerate()
        .map(|(index, seat)| CloudStatus {
            assistant: seat.assistant.clone(),
            maker: Some(seat.maker),
            linked: index == 0,
            looked: (index == 0).then_some(now),
            code: (index == 1).then(|| ("KRX37WNQ".into(), now + 9 * MINUTE)),
            ..CloudStatus::default()
        })
        .collect();
    let cloud_news = Told::Cloud {
        space: script.space.clone(),
        address: Some("https://relay.example.com/mcp".into()),
        online: true,
        assistants,
    };

    script.add(
        By::User,
        posted("Compare the two rollout notes before we publish.", false),
    );
    for (index, seat) in cloud.into_iter().enumerate() {
        let title = if index == 0 {
            "Research release practices"
        } else {
            "Review the rollout notes"
        };
        let id = TaskId(script.add(
            By::Main,
            Fact::Assigned {
                seat: seat.name.clone(),
                cloud: Some(seat.clone()),
                name: seat.name.clone(),
                title: title.into(),
                text: "Use the notes in this task.".into(),
            },
        ));
        script.add(By::Globe, Fact::CloudTook { task: id });
        let report = if index == 0 {
            "The staged rollout makes the first-day comparisons easier."
        } else {
            "The rollback section is ready. Add a link to the status page."
        };
        script.add(By::Task(id), moved(id.0, TaskState::Ready, report));
    }

    let shell = film.shell.clone();
    let team = script.team.clone();
    film.act(move |_, cx| {
        shell.update(cx, |shell, cx| {
            shell.spaces[0].project.profile.team = Some(team);
            shell.share_teams(cx);
        })
    });
    film.hear([script.board(), cloud_news]);
    film.show(Spot::At(Place::Main));
    film.take("cloud-reports");
    let shell = film.shell.clone();
    film.act(move |w, cx| shell.update(cx, |shell, cx| shell.open_profile(w, cx)));
    film.scroll(680.);
    film.take("cloud-team");
    film.scroll(220.);
    film.take("cloud-setup");
}
