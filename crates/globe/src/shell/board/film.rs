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
    Agent, By, CloudSeat, CloudStatus, End, Fact, Maker, Seat, TaskId, TaskState, Team, Told,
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
    Team {
        main: Seat {
            name: "main".into(),
            ..seat("Orchestrator", Provider::Claude, "claude-opus-5-6")
        },
        seats: vec![
            seat("Builder", Provider::Codex, "gpt-6.1-terra"),
            seat("Tester", Provider::Claude, "claude-sonnet-5-6"),
            Seat {
                permissions: Permissions::Bypass,
                ..seat("PR tester", Provider::Codex, "gpt-6.1-terra")
            },
        ],
        ..Team::default()
    }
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

struct Scene {
    task: TaskId,
    hover: u64,
    reply: u64,
}

/// A scripted review, with a second task running alongside it.
fn story(script: &mut Script) -> Scene {
    let start: jiff::civil::DateTime = "2026-12-25T15:00:00".parse().unwrap();
    script.now = start
        .to_zoned(jiff::tz::TimeZone::system())
        .unwrap()
        .timestamp()
        .as_millisecond() as u64;
    script.team = team();
    script.memory = "# Relay\n\n- Rust and SQLite.\n- Ask before anything reaches `main`.\n".into();
    let request = script.add(By::User, posted(
        "Yo @main the relay drops phones on slow links. Fix it, and add a health check. Ask me before you merge.",
        false,
    ));
    script.begin(Agent::Main, "main-chat");
    script.add(
        By::Main,
        Fact::Read {
            entries: vec![request],
        },
    );
    for _ in 0..6 {
        script.add(
            By::Main,
            Fact::Read {
                entries: Vec::new(),
            },
        );
        script.now -= MINUTE;
    }
    script.now -= 3 * MINUTE;
    script.add(
        By::Main,
        posted(
            "@sam Two jobs that touch different files, so both start now.",
            true,
        ),
    );
    let slow = script.assign(
        "codex-builder",
        "Let the write limit grow with the message. Branch from `main`.",
    );
    script.start(slow, "builder-chat");
    let health = script.assign(
        "claude-tester",
        "Add a health check that looks at the database.",
    );
    script.start(health, "health-chat");
    script.add(
        By::Globe,
        Fact::Placed {
            task: TaskId(health),
            branch: "globe/health-check".into(),
            folder: "/tmp/relay-health".into(),
        },
    );
    let (one, two) = (By::Task(TaskId(slow)), By::Task(TaskId(health)));
    script.now += 10 * MINUTE;
    let ready = script.add(one, moved(slow, TaskState::Ready,
        "The limit is 10 s plus 1 s for each 32 KiB. 4 new tests, `cargo test` passes (212). Commit `4e1c09a` on `globe/write-limit`. [Review](https://example.org/review).",
    ));
    script.now += 2 * MINUTE;
    let sent_back = script.add(By::Main, moved(slow, TaskState::Assigned,
        "Right as far as it goes. Missing: `slow_link_keeps_the_phone` still fails 1 run in 10 (line 88, expected 4 frames, got 3). Wait for the frame, run it 20 times in a row, same branch.",
    ));
    let hover = script.add(
        By::Main,
        posted(
            "@sam The health check is with the tester. Nothing for you to do yet.",
            true,
        ),
    );
    let reply = script.add(
        By::User,
        Fact::Posted {
            task: None,
            text: "Make it 30 s at most".into(),
            needs_user: false,
            reply: Some(ready),
        },
    );
    script.add(
        By::Main,
        Fact::Read {
            entries: vec![reply],
        },
    );
    script.add(
        By::Globe,
        Fact::Ended {
            who: Agent::Task(TaskId(slow)),
            how: End::Done,
            why: String::new(),
        },
    );
    let agent = Agent::Task(TaskId(slow));
    let step = script.add(
        By::Globe,
        Fact::Took {
            to: agent,
            seat: script.team.seats[0].clone(),
            starts: false,
            entries: vec![sent_back, reply],
        },
    );
    script.add(
        By::Globe,
        Fact::Carried {
            step,
            thread: "builder-chat".into(),
        },
    );
    script.add(
        By::User,
        Fact::Reacted {
            post: reply,
            emoji: "👍".into(),
            on: true,
        },
    );
    script.add(
        By::User,
        Fact::Pinned {
            post: ready,
            on: true,
        },
    );
    script.add(
        two,
        within(health, "I can read the database from the health endpoint. I added a test for a locked database and committed it as `19b823f`."),
    );
    script.add(
        two,
        within(health, "@main Should a locked database answer `503`?"),
    );
    script.add(
        By::Main,
        within(
            health,
            "Claude Tester, I’d return `503` only when a read takes longer than 1 second.",
        ),
    );
    script.add(
        one,
        moved(
            slow,
            TaskState::Ready,
            "Capped at 30 s. The slow-link test passed all 20 runs.",
        ),
    );
    script.add(
        By::Main,
        moved(slow, TaskState::Done, "Reviewed it. Tests pass."),
    );
    script.add(By::Main, Fact::Asked {
        text: "@sam Merge **Let the write limit grow with the message** into `main`? 3 files, 5 new tests.".into(),
        options: vec!["Merge it".into(), "Show me the diff first".into()],
    });
    Scene {
        task: TaskId(health),
        hover,
        reply,
    }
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

    fn channel(&mut self, act: impl FnOnce(&mut super::Channel, &mut Context<super::Channel>)) {
        let shell = self.shell.clone();
        self.act(move |_, cx| {
            let channel = shell.read(cx).open_channel().unwrap();
            channel.update(cx, act);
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
    for (size, width, height) in [("", 1020., 1090.), ("-small", 720., 500.)] {
        let root = tempfile::tempdir().unwrap();
        let mut film = Film::open(root.path(), out.clone(), width, height);
        let mut empty = film.script(1);
        film.hear([empty.board()]);
        let mut script = film.script(0);
        let scene = story(&mut script);
        film.hear([script.board()]);
        film.show(Spot::At(Place::Main));
        film.channel(|channel, cx| {
            channel.actions.row_hover = Some(scene.hover);
            cx.notify();
        });
        film.take(&format!("main-chat{size}"));
        film.channel(|channel, cx| {
            channel.actions.row_hover = None;
            channel.actions.pins = true;
            channel.actions.reply = Some(scene.reply);
            cx.notify();
        });
        film.take(&format!("reply-and-pins{size}"));
        film.channel(|channel, cx| {
            channel.actions.pins = false;
            channel.actions.reply = None;
            cx.notify();
        });
        film.show(Spot::At(Place::Task(scene.task)));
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
        film.side(Some(Side::Task(scene.task)));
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
    script.now = now.saturating_sub(12 * MINUTE);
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
    film.scroll(450.);
    film.take("cloud-reports");
    let shell = film.shell.clone();
    film.act(move |w, cx| shell.update(cx, |shell, cx| shell.open_profile(w, cx)));
    film.scroll(680.);
    film.take("cloud-team");
    film.scroll(220.);
    film.take("cloud-setup");
}
