use super::{Graph, OpenFile, Theme};
use crate::{files::Folder, motion::Motion};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

fn open<'a>(cx: &'a mut TestAppContext, root: &Path) -> (Entity<Graph>, &'a mut VisualTestContext) {
    let root = root.to_owned();
    let (graph, cx) = cx.add_window_view(move |_, cx| {
        Motion::Reduced.choose(cx);
        let mut graph = Graph::new(Theme::for_space(0));
        graph.follow_changes(root, vec!["edit.ts".into(), "gone.ts".into()], cx);
        graph
    });
    cx.run_until_parked();
    (graph, cx)
}

fn spoken(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.update(|_, cx| cx.refresh_windows());
    cx.run_until_parked();
    cx.update(|window, _| window.debug_a11y_tree_json().unwrap())
}

#[gpui::test]
fn a_turn_shows_omissions_and_opens_changed_files_and_current_neighbors(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("edit.ts"), "import './used'").unwrap();
    fs::write(root.path().join("used.ts"), "").unwrap();
    let (graph, cx) = open(cx, root.path());
    let opened = Rc::new(RefCell::new(Vec::new()));
    let heard = opened.clone();
    cx.update(|_, cx| {
        cx.subscribe(&graph, move |_, OpenFile(path), _| {
            heard.borrow_mut().push(path.clone());
        })
        .detach();
    });
    assert_eq!(
        graph.read_with(cx, |g, _| g.detail()),
        "1 changed  ·  1 neighbor"
    );
    assert!(spoken(cx).contains("1 omitted"));
    assert!(cx.debug_bounds("turn-map-partial").is_none());
    for width in [800., 310.] {
        cx.simulate_resize(size(px(width), px(420.)));
        cx.run_until_parked();
        let key = cx.debug_bounds("graph-key").unwrap();
        let omitted = cx.debug_bounds("turn-map-omitted").unwrap();
        assert!(key.contains(&omitted.center()));
        assert!(omitted.left() >= px(0.) && omitted.right() <= px(width));
    }
    for (i, label) in [
        "Changed this turn  ·  edit.ts",
        "Direct neighbor  ·  used.ts",
    ]
    .into_iter()
    .enumerate()
    {
        let at = graph.read_with(cx, |g, _| g.screen(g.atlas.points[i]).0);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        assert_eq!(graph.read_with(cx, |g, _| g.detail()), label);
        assert!(cx.debug_bounds("turn-map-omitted").is_some());
        cx.simulate_click(at, Modifiers::default());
    }
    assert_eq!(*opened.borrow(), ["edit.ts", "used.ts"].map(PathBuf::from));

    let at = graph.read_with(cx, |g, _| g.screen(g.atlas.points[0]).0);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    graph.update(cx, |g, cx| {
        g.follow_changes(root.path().to_owned(), vec!["used.ts".into()], cx)
    });
    cx.run_until_parked();
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert_eq!(
        opened.borrow().len(),
        2,
        "a press belongs to its original turn"
    );
    let at = graph.read_with(cx, |g, _| g.screen(g.atlas.points[1]).0);
    let before = graph.read_with(cx, |g, _| g.orientation());
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    let away = at + point(px(20.), px(-12.));
    cx.simulate_mouse_move(away, MouseButton::Left, Modifiers::default());
    assert_ne!(graph.read_with(cx, |g, _| g.orientation()), before);
    cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert_eq!(opened.borrow().len(), 2, "dragging back is still a drag");

    graph.update(cx, |g, cx| g.follow(root.path().to_owned(), false, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("turn-map-omitted").is_none());
    assert_eq!(graph.read_with(cx, |g, _| g.detail()), "2 files  ·  1 link");
}

#[gpui::test]
fn a_turn_follows_new_incoming_links_and_reports_a_partial_listing(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("edit.ts"), "").unwrap();
    fs::write(root.path().join("user.ts"), "").unwrap();
    let (graph, cx) = open(cx, root.path());
    let folder = cx.update(|_, cx| Folder::at(root.path(), cx));
    for (text, neighbors) in [("import './edit'", 1), ("", 0)] {
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        fs::write(root.path().join("user.ts"), text).unwrap();
        folder.read_with(cx, |f, _| f.touch("user.ts"));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        graph.read_with(cx, |g, _| {
            assert_eq!(g.atlas.data.files.len(), 1 + neighbors);
            assert_eq!(g.atlas.data.links.len(), neighbors);
            assert_eq!(g.atlas.data.files[0], Path::new("edit.ts"));
            assert!(g.atlas.changed(0));
        });
    }
    folder.update(cx, |folder, cx| folder.cut(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("turn-map-partial").is_some());
    assert!(cx.debug_bounds("turn-map-omitted").is_some());
    let labels = spoken(cx);
    assert!(labels.contains("Partial scan") && labels.contains("At least 1 omitted"));
}
