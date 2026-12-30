//! Draw native controls with the real Metal renderer, without borrowing or
//! focusing an existing window. See scripts/capture-workspace.sh.
mod workspace;

use crate::{
    accounts::{Provider, Status},
    shell::{Shell, Startup},
};
use gpui::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};
use gpui_component::Root;
use std::{path::PathBuf, sync::Arc, time::Duration};

fn platform() -> HeadlessAppContext {
    let cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx
}

fn renderer() -> HeadlessAppContext {
    let mut cx = platform();
    cx.update(crate::initialize);
    cx.update(|cx| cx.set_reduce_motion(true));
    cx
}

fn capture(cx: &mut HeadlessAppContext, window: AnyWindowHandle, name: String) {
    let output = PathBuf::from(std::env::var_os("GLOBE_CAPTURE_DIR").expect("output directory"));
    for _ in 0..8 {
        cx.advance_clock(Duration::from_millis(24));
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }
    let image = cx.capture_screenshot(window).unwrap();
    image.save(output.join(format!("{name}.png"))).unwrap();
}

#[test]
#[ignore = "saves native window captures in GLOBE_CAPTURE_DIR"]
fn first_run_windows() {
    let mut cx = renderer();
    let profile = tempfile::tempdir().unwrap();
    for (label, width, height) in [("regular", 1120., 760.), ("compact", 720., 460.)] {
        let startup = Startup::begin(Some(profile.path().join(label).join("spaces.json")));
        let window: AnyWindowHandle = cx
            .open_window(size(px(width), px(height)), move |window, cx| {
                let shell = cx.new(|cx| Shell::new(startup, window, cx));
                cx.new(|cx| Root::new(shell, window, cx))
            })
            .unwrap()
            .into();
        let shell = cx
            .update_window(window, |root, _, cx| {
                root.downcast::<Root>()
                    .unwrap()
                    .read(cx)
                    .view()
                    .clone()
                    .downcast::<Shell>()
                    .unwrap()
            })
            .unwrap();
        for screen in ["welcome", "install", "agent", "clone", "clone-error"] {
            cx.update_window(window, |_, window, cx| {
                shell.update(cx, |shell, cx| match screen {
                    "install" => shell.subscriptions.update(cx, |view, cx| {
                        view.checked(Provider::Claude, Status::Missing, cx);
                        view.checked(Provider::Codex, Status::Missing, cx);
                    }),
                    "agent" => shell.add_agent(window, cx),
                    "clone" => {
                        shell.pause_agent(window, cx);
                        shell.open_clone(window, cx);
                    }
                    "clone-error" => window.dispatch_action(
                        Box::new(gpui_component::input::Enter {
                            secondary: false,
                            shift: false,
                        }),
                        cx,
                    ),
                    _ => {}
                });
            })
            .unwrap();
            capture(&mut cx, window, format!("{screen}-{label}"));
        }
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
#[ignore = "saves native editor captures in GLOBE_CAPTURE_DIR"]
fn file_editor_windows() {
    use crate::document::{Document, Edit};
    use globe_core::git::Workspace;
    use globe_engine::{engine::Engine, history::Record};

    let mut cx = renderer();
    crate::ui::enter(crate::shell::welcome::THEME);
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let file = PathBuf::from("files.rs");
    let text = include_str!("../../files.rs").to_owned();
    std::fs::write(root.join(&file), &text).unwrap();
    let engine = Engine::new(None);
    let thread = engine.adopt(Record::new(root.clone()), Default::default());
    engine.sync();
    assert!(engine.caught_up());
    for (label, width, height) in [("regular", 1120., 760.), ("compact", 640., 480.)] {
        for conflict in [false, true] {
            let preview = if conflict {
                text.replace("100_000", "120_000")
                    .replace("usize = 100;", "usize = 200;")
            } else {
                text.clone()
            };
            assert_eq!(preview != text, conflict);
            let edit = Edit {
                root: root.clone(),
                path: file.clone(),
                preview: preview.into(),
                line: 18,
            };
            let workspace = Workspace::Project(root.clone());
            let thread = thread.clone();
            let window: AnyWindowHandle = cx
                .open_window(size(px(width), px(height)), move |window, cx| {
                    let document = cx.new(|cx| Document::new(thread, workspace, edit, window, cx));
                    cx.new(|cx| Root::new(document, window, cx))
                })
                .unwrap()
                .into();
            let screen = if conflict {
                "file-conflict"
            } else {
                "file-editor"
            };
            capture(&mut cx, window, format!("{screen}-{label}"));
            if conflict {
                cx.update_window(window, |root, window, cx| {
                    let doc = root
                        .downcast::<Root>()
                        .unwrap()
                        .read(cx)
                        .view()
                        .clone()
                        .downcast::<Document>()
                        .unwrap();
                    doc.update(cx, |doc, cx| doc.jump(window, cx));
                })
                .unwrap();
                capture(&mut cx, window, format!("file-difference-{label}"));
            }
            cx.update_window(window, |_, window, _| window.remove_window())
                .unwrap();
        }
    }
    engine.shutdown();
}
