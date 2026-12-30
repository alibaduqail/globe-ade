use super::{Explorer, line_range, split_line};
use crate::{
    files::Folder,
    open::{self, Task},
};
use gpui::{
    AppContext, Context, Entity, IntoElement, Modifiers, Render, TestAppContext, VisualTestContext,
    Window, div, prelude::*, px, size,
};
use gpui_component::Root;
use std::{fs, os::unix::fs::symlink, path::Path, time::Duration};
use tempfile::tempdir;

fn browser<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
) -> (Entity<Explorer>, &'a mut VisualTestContext) {
    let root = root.to_owned();
    cx.update(crate::initialize);
    let (host, cx) = cx.add_window_view(move |window, cx| {
        let explorer = cx.new(|cx| Explorer::new(root, "bakery".into(), window, cx));
        explorer.read(cx).focus_handle(cx).focus(window, cx);
        Root::new(explorer, window, cx)
    });
    let explorer = host.read_with(cx, |host, _| {
        host.view().clone().downcast::<Explorer>().unwrap()
    });
    cx.simulate_resize(size(px(420.), px(420.)));
    cx.run_until_parked();
    (explorer, cx)
}

/// Tells the folder that these files changed, as the system would.
fn touch(view: &Entity<Explorer>, cx: &mut VisualTestContext, paths: &[&str]) {
    // The last look is over, and the next one waits for a pause.
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        for path in paths {
            view.folder.read(cx).touch(path);
        }
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn note(view: &Entity<Explorer>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, _| view.preview.as_ref().unwrap().note.clone())
}

fn names(view: &Entity<Explorer>, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let rows = view.rows.iter();
        rows.map(|row| row.path.display().to_string()).collect()
    })
}

fn text(view: &Entity<Explorer>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, cx| match &view.preview.as_ref().unwrap().view {
        Some(super::View::Text(editor)) => editor.read(cx).value().to_string(),
        _ => panic!("no text on screen"),
    })
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    assert!(
        cx.debug_bounds("explorer")
            .unwrap()
            .contains(&bounds.center())
    );
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn navigate_search_and_reference_a_file_at_minimum_size(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("README"), "hello").unwrap();
    fs::write(root.join("src/a.rs"), "first").unwrap();
    fs::write(root.join("src/b.rs"), "second").unwrap();
    let (view, cx) = browser(cx, root);
    let mut events = cx.events::<super::Attach, _>(&view);
    click(cx, "explorer-row-0");
    click(cx, "explorer-up");
    cx.simulate_input("SRC/");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let preview = cx.debug_bounds("explorer-preview").unwrap();
    assert!(preview.size.height > px(300.));
    assert!(preview.top() >= cx.debug_bounds("explorer-attach").unwrap().bottom());
    cx.simulate_keystrokes("secondary-a x secondary-a secondary-c");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("second")
    );
    click(cx, "explorer-attach");
    assert_eq!(events.try_recv().unwrap().0, Path::new("src/b.rs"));
    assert!(events.try_recv().is_err());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("explorer-search").is_some());
    cx.simulate_input("missing");
    assert!(cx.debug_bounds("explorer-empty").is_some());
}

#[gpui::test]
fn refresh_recovers_an_unavailable_folder(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path().join("worktree");
    let (_, cx) = browser(cx, &root);
    assert!(cx.debug_bounds("explorer-error").is_some());
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), "").unwrap();
    click(cx, "explorer-refresh");
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert!(cx.debug_bounds("explorer-error").is_none());
    click(cx, "explorer-row-0");
}

#[gpui::test]
fn a_list_with_missing_files_says_so(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a"), "").unwrap();
    let (view, cx) = browser(cx, dir.path());
    assert!(cx.debug_bounds("explorer-limit").is_none());
    let folder = view.read_with(cx, |view, _| view.folder.clone());
    folder.update(cx, |folder, cx| folder.cut(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("explorer-limit").is_some());
    cx.simulate_input("missing");
    cx.run_until_parked();
    assert!(cx.debug_bounds("explorer-empty").is_some());
    assert!(cx.debug_bounds("explorer-limit").is_some());
}

#[gpui::test]
fn a_cut_file_says_so_and_only_whole_lines_are_copied(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let line = "7179509,Lima\n";
    fs::write(dir.path().join("data.csv"), line.repeat(400_000)).unwrap();
    let (view, cx) = browser(cx, dir.path());
    click(cx, "explorer-row-0");
    assert_eq!(note(&view, cx), "Only the first 322,638 lines of 5.2 MB");
    assert!(cx.debug_bounds("explorer-note").is_some());
    let shown = text(&view, cx);
    assert!(shown.lines().all(|shown| shown == line.trim_end()));
}

#[gpui::test]
fn a_new_file_shows_up_by_itself_and_an_open_one_is_read_again(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let (view, cx) = browser(cx, root);
    assert!(cx.debug_bounds("explorer-empty").is_some());
    fs::write(root.join("b.html"), "one").unwrap();
    touch(&view, cx, &["b.html"]);
    assert_eq!(names(&view, cx), ["b.html"]);
    fs::write(root.join("c.html"), "").unwrap();
    touch(&view, cx, &["c.html"]);
    // The cursor stays on its file when one comes before it.
    cx.simulate_keystrokes("down");
    fs::write(root.join("a.html"), "").unwrap();
    touch(&view, cx, &["a.html"]);
    assert_eq!(names(&view, cx), ["a.html", "b.html", "c.html"]);
    assert_eq!(view.read_with(cx, |view, _| view.cursor), 2);

    click(cx, "explorer-row-1");
    assert_eq!(text(&view, cx), "one");
    fs::write(root.join("b.html"), "two").unwrap();
    touch(&view, cx, &["b.html"]);
    assert_eq!(text(&view, cx), "two");
    fs::remove_file(root.join("b.html")).unwrap();
    touch(&view, cx, &["b.html"]);
    assert!(cx.debug_bounds("explorer-error").is_some());
}

#[gpui::test]
fn every_file_can_go_to_the_chat_and_only_the_latest_one_shows(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("model.parquet"), [0, 1]).unwrap();
    fs::write(root.join("ok"), "").unwrap();
    let (view, cx) = browser(cx, root);
    let mut events = cx.events::<super::Attach, _>(&view);
    click(cx, "explorer-row-0");
    assert!(cx.debug_bounds("explorer-nothing").is_some());
    click(cx, "explorer-attach");
    assert_eq!(events.try_recv().unwrap().0, Path::new("model.parquet"));
    view.update(cx, |this, cx| {
        this.open("model.parquet".into(), cx);
        this.open("ok".into(), cx);
    });
    cx.run_until_parked();
    click(cx, "explorer-attach");
    assert_eq!(events.try_recv().unwrap().0, Path::new("ok"));
    assert!(cx.debug_bounds("explorer-preview").is_some());
    click(cx, "explorer-back");
    assert!(cx.debug_bounds("explorer-search").is_some());
}

#[gpui::test]
fn a_search_finds_names_in_any_form_and_goes_to_a_line(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    // As a Mac program can store it, in two parts.
    fs::write(root.join("Mu\u{308}ller.md"), "one\ntwo\nthree\n").unwrap();
    fs::write(root.join("other.md"), "").unwrap();
    let (view, cx) = browser(cx, root);
    cx.simulate_input("m\u{fc}ller.md:2");
    assert_eq!(names(&view, cx).len(), 1);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let selected = view.read_with(cx, |view, cx| {
        let Some(super::View::Text(editor)) = &view.preview.as_ref().unwrap().view else {
            panic!("no text on screen");
        };
        editor.read(cx).selected_value().to_string()
    });
    assert_eq!(selected, "two");
}

#[test]
fn a_line_is_split_from_the_path() {
    assert_eq!(split_line("src/a.rs:42"), ("src/a.rs", Some(42)));
    assert_eq!(split_line("src/a.rs:42:7"), ("src/a.rs", Some(42)));
    assert_eq!(split_line("src/a.rs"), ("src/a.rs", None));
    assert_eq!(split_line("a: b.md"), ("a: b.md", None));
    assert_eq!(line_range("é\nb\n", 2), Some(3..4));
    assert_eq!(line_range("a\n", 9), None);
}

#[gpui::test]
fn prose_wraps_and_code_does_when_asked(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let long = "word ".repeat(400);
    for name in ["chapter.md", "main.rs"] {
        fs::write(dir.path().join(name), &long).unwrap();
    }
    let (view, cx) = browser(cx, dir.path());
    let wraps =
        |cx: &VisualTestContext| view.read_with(cx, |view, _| view.preview.as_ref().unwrap().wrap);
    click(cx, "explorer-row-0");
    assert!(wraps(cx));
    click(cx, "explorer-back");
    click(cx, "explorer-row-1");
    assert!(!wraps(cx));
    click(cx, "explorer-wrap");
    assert!(wraps(cx));
}

#[gpui::test]
fn a_picture_shows_with_its_size(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    image::RgbaImage::from_pixel(5000, 40, image::Rgba([200, 90, 30, 255]))
        .save(root.join("chart.png"))
        .unwrap();
    fs::write(root.join("not.png"), "text").unwrap();
    let (view, cx) = browser(cx, root);
    click(cx, "explorer-row-0");
    assert!(cx.debug_bounds("explorer-picture").is_some());
    assert!(note(&view, cx).starts_with("5000 × 40"));
    click(cx, "explorer-back");
    click(cx, "explorer-row-1");
    assert!(cx.debug_bounds("explorer-nothing").is_some());
}

#[gpui::test]
fn a_link_says_where_it_leads(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root = dir.path();
    fs::write(outside.path().join("private"), "private").unwrap();
    fs::write(root.join("real.csv"), "rows").unwrap();
    symlink(outside.path(), root.join("a-raw")).unwrap();
    symlink("real.csv", root.join("latest.csv")).unwrap();
    let (view, cx) = browser(cx, root);
    assert_eq!(names(&view, cx), ["a-raw", "latest.csv", "real.csv"]);
    assert!(cx.debug_bounds("explorer-link-0").is_some());
    assert!(cx.debug_bounds("explorer-link-2").is_none());
    click(cx, "explorer-row-0");
    assert!(cx.debug_bounds("explorer-nothing").is_some());
    assert!(cx.debug_bounds("explorer-open").is_none());
    click(cx, "explorer-back");
    click(cx, "explorer-row-1");
    assert_eq!(text(&view, cx), "rows");
}

#[gpui::test]
fn a_reload_through_a_link_blocks_editing_before_the_listing_catches_up(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let path = root.join("latest.csv");
    fs::write(&path, "rows").unwrap();
    fs::write(root.join("source.csv"), "rows").unwrap();
    let (view, cx) = browser(cx, root);
    view.update(cx, |view, cx| view.open("latest.csv".into(), cx));
    cx.run_until_parked();
    let old = view.read_with(cx, |view, _| view.edit_target().unwrap());
    assert!(cx.debug_bounds("explorer-edit-here").is_some());

    // Closing an editor reloads the preview before the next folder scan.
    fs::remove_file(&path).unwrap();
    symlink("source.csv", &path).unwrap();
    view.update(cx, Explorer::reload);
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "rows");
    assert!(view.read_with(cx, |view, _| view.edit_target().is_none()));
    assert!(cx.debug_bounds("explorer-edit-here").is_none());
    assert!(cx.debug_bounds("explorer-open").is_none());

    fs::remove_file(&path).unwrap();
    fs::write(&path, "rows").unwrap();
    view.update(cx, Explorer::reload);
    cx.run_until_parked();
    assert!(cx.debug_bounds("explorer-edit-here").is_some());
    let mut edits = cx.events::<crate::document::Edit, _>(&view);
    view.update(cx, |view, cx| view.edit_here(&old, cx));
    assert!(edits.try_recv().is_err());
    click(cx, "explorer-edit-here");
    assert_eq!(edits.try_recv().unwrap().path, Path::new("latest.csv"));
}

#[gpui::test]
fn a_link_preview_follows_edits_retargets_and_removal(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("rows")).unwrap();
    fs::write(root.join("rows/a.csv"), "first").unwrap();
    fs::write(root.join("rows/b.csv"), "second").unwrap();
    let link = root.join("latest.csv");
    symlink("rows/a.csv", &link).unwrap();
    let (view, cx) = browser(cx, root);
    view.update(cx, |view, cx| view.open("latest.csv".into(), cx));
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "first");

    fs::write(root.join("rows/a.csv"), "edited").unwrap();
    touch(&view, cx, &["rows/a.csv"]);
    assert_eq!(text(&view, cx), "edited");

    fs::remove_file(&link).unwrap();
    symlink("rows/b.csv", &link).unwrap();
    touch(&view, cx, &["latest.csv"]);
    assert_eq!(text(&view, cx), "second");
    fs::write(root.join("rows/b.csv"), "changed").unwrap();
    touch(&view, cx, &["rows/b.csv"]);
    assert_eq!(text(&view, cx), "changed");

    fs::remove_file(root.join("rows/b.csv")).unwrap();
    touch(&view, cx, &["rows/b.csv"]);
    assert!(cx.debug_bounds("explorer-nothing").is_some());
    fs::remove_file(link).unwrap();
    touch(&view, cx, &["latest.csv"]);
    assert!(cx.debug_bounds("explorer-error").is_some());
}

#[gpui::test]
fn a_file_goes_to_the_program_that_shows_it(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("index.html"), "<h1>Bread</h1>\n\n").unwrap();
    fs::write(root.join("setup.command"), "rm -rf /").unwrap();
    fs::write(root.join("trick.txt"), "#!/bin/sh").unwrap();
    let (view, cx) = browser(cx, root);
    open::tests::started();
    click(cx, "explorer-row-0");
    click(cx, "explorer-open");
    assert_eq!(
        open::tests::started(),
        [Task::Open(root.join("index.html"))]
    );
    click(cx, "explorer-show");
    assert_eq!(
        open::tests::started(),
        [Task::Show(root.join("index.html"))]
    );

    let editor = cx.update(|_, cx| open::tests::have_editor(cx));
    view.update(cx, |view, cx| view.open_at("index.html".into(), 2, cx));
    cx.run_until_parked();
    click(cx, "explorer-edit");
    let expected = Task::Edit(editor, root.join("index.html"), Some(2));
    assert_eq!(open::tests::started(), [expected]);

    // A script goes to the editor and nowhere else.
    click(cx, "explorer-back");
    click(cx, "explorer-row-1");
    assert!(cx.debug_bounds("explorer-edit").is_some());
    assert!(cx.debug_bounds("explorer-open").is_none());
    click(cx, "explorer-back");
    click(cx, "explorer-row-2");
    click(cx, "explorer-open");
    assert!(cx.debug_bounds("explorer-refused").is_some());
    assert_eq!(open::tests::started(), []);
}

/// A page that something else can cover.
struct Page {
    files: Entity<Explorer>,
    covered: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .when(!self.covered, |page| page.child(self.files.clone()))
    }
}

#[gpui::test]
fn the_folder_is_followed_only_while_it_is_on_screen(cx: &mut TestAppContext) {
    let dir = tempdir().unwrap();
    let root = dir.path().to_owned();
    fs::write(root.join("a"), "").unwrap();
    cx.update(crate::initialize);
    let cwd = root.clone();
    let (host, cx) = cx.add_window_view(move |window, cx| {
        let files = cx.new(|cx| Explorer::new(cwd, "bakery".into(), window, cx));
        let page = cx.new(|_| Page {
            files,
            covered: false,
        });
        Root::new(page, window, cx)
    });
    let page = host.read_with(cx, |host, _| {
        host.view().clone().downcast::<Page>().unwrap()
    });
    let view = page.read_with(cx, |page, _| page.files.clone());
    let looks =
        |cx: &mut VisualTestContext| cx.update(|_, cx| Folder::at(&root, cx).read(cx).looks);
    cx.run_until_parked();
    assert_eq!(looks(cx), 1);
    let cover = |covered: bool, cx: &mut VisualTestContext| {
        page.update(cx, |page, cx| {
            page.covered = covered;
            cx.notify();
        });
        cx.run_until_parked();
    };
    cover(true, cx);
    fs::write(root.join("b"), "").unwrap();
    touch(&view, cx, &["b"]);
    assert_eq!(looks(cx), 1, "nobody looks at the files");
    cover(false, cx);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(looks(cx), 2);
    assert_eq!(names(&view, cx), ["a", "b"]);
}

#[gpui::test]
fn a_folder_that_something_else_has_listed_shows_at_once(cx: &mut TestAppContext) {
    let root = tempdir().unwrap();
    fs::write(root.path().join("rye.ts"), "").unwrap();
    cx.update(crate::initialize);
    // As the graph does, for longer than Files is open.
    let folder = cx.update(|cx| Folder::at(root.path(), cx));
    let _need = cx.update(|cx| folder.update(cx, |folder, cx| folder.need(cx)));
    cx.run_until_parked();
    let (view, cx) = browser(cx, root.path());
    assert_eq!(names(&view, cx), ["rye.ts"]);
}
