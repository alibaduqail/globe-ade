//! Draw the actual desktop board and team editor with synthetic host messages.
use super::{
    Place,
    script::{Script, posted},
};
use crate::shell::{Shell, board::Spot};
use globe_engine::board::{By, CloudSeat, CloudStatus, Fact, Maker, TaskId, TaskState, Told};
use gpui::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};
use std::{path::PathBuf, sync::Arc, time::Duration};

fn story(space: String) -> (Script, Told) {
    let mut script = Script::new(space);
    script.memory = "Check the release guide before publishing.".into();
    script.add(By::User, posted("Review the release notes.", false));
    let mut assistants = Vec::new();
    for (maker, id, name, title, response) in [
        (
            Maker::Chatgpt,
            "AAAAAAAAAAAAAAAAAAAAAA",
            "research",
            "Research",
            "The schedule is ready for review.",
        ),
        (
            Maker::Grok,
            "BBBBBBBBBBBBBBBBBBBBBA",
            "reviews",
            "Reviewer",
            "Add a link to the status page.",
        ),
    ] {
        let seat = CloudSeat {
            maker,
            assistant: id.into(),
            name: name.into(),
            title: title.into(),
        };
        script.team.cloud.push(seat.clone());
        assistants.push(CloudStatus {
            assistant: id.into(),
            maker: Some(maker),
            linked: true,
            ..CloudStatus::default()
        });
        let task = TaskId(script.add(
            By::Main,
            Fact::Assigned {
                seat: seat.name.clone(),
                name: seat.name.clone(),
                cloud: Some(seat),
                title: format!("Review the rollout plan with {title}"),
                text: "Check the rollout notes in this task.".into(),
            },
        ));
        script.add(By::Globe, Fact::CloudTook { task });
        script.add(
            By::Task(task),
            Fact::Moved {
                task,
                to: TaskState::Ready,
                text: response.into(),
                needs_user: false,
            },
        );
    }
    let status = Told::Cloud {
        space: script.space.clone(),
        address: Some("https://relay.example.com/mcp".into()),
        online: true,
        assistants,
    };
    (script, status)
}

#[test]
#[ignore = "saves native board captures in GLOBE_CAPTURE_DIR"]
fn cloud_assistants() {
    let output = PathBuf::from(std::env::var_os("GLOBE_CAPTURE_DIR").expect("output directory"));
    std::fs::create_dir_all(&output).unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx.update(crate::initialize);
    cx.update(|cx| cx.set_reduce_motion(true));
    for (label, width, height) in [("regular", 1200., 900.), ("compact", 720., 500.)] {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let mut made = None;
        let window: AnyWindowHandle = cx
            .open_window(size(px(width), px(height)), |window, cx| {
                let shell = cx.new(|cx| Shell::open(None, window, cx));
                made = Some(shell.clone());
                cx.new(|cx| gpui_component::Root::new(shell, window, cx))
            })
            .unwrap()
            .into();
        let shell = made.unwrap();
        cx.update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| {
                shell.host.pretend();
                shell.open_folders(vec![root], window, cx);
                let index = shell.active;
                let project = &mut shell.spaces[index].project;
                project.profile.name = "Release guide".into();
                let (mut script, status) = story(globe_engine::engine::space_id(&project.root));
                project.profile.board.team = Some(script.team.clone());
                shell.share_teams(cx);
                shell.hear_board(script.board(), cx);
                shell.hear_board(status, cx);
                shell.show_talk(Spot::At(Place::Main), window, cx);
            });
        })
        .unwrap();
        for view in ["reports", "team", "setup", "memory"] {
            cx.update_window(window, |_, window, cx| {
                shell.update(cx, |shell, cx| match view {
                    "team" => shell.open_team(window, cx),
                    "setup" | "memory" => {
                        let by = if view == "setup" { 320. } else { 500. };
                        crate::ui::page(&shell.page_scroll, px(by));
                        cx.notify();
                    }
                    _ => {}
                });
            })
            .unwrap();
            for _ in 0..5 {
                cx.advance_clock(Duration::from_millis(24));
                cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
                    .unwrap();
                cx.run_until_parked();
            }
            let image = cx.capture_screenshot(window).unwrap();
            image
                .save(output.join(format!("board-{view}-{label}.png")))
                .unwrap();
        }
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
    }
}
