//! Hands a file of a project to another program. Agents and strangers write
//! these files, so Globe opens only kinds that a program shows. It never opens
//! what the system would run, whatever the user has set up for it.
use crate::files::preview;
use globe_core::login_shell;
use gpui::{prelude::*, *};
use std::{
    os::unix::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// A web page or a drawing, which the browser shows.
const PAGES: &[&str] = &["html", "htm", "xhtml", "svg"];
#[rustfmt::skip]
const DOCUMENTS: &[&str] = &[
    // Text that nothing runs. Other code opens in an editor.
    "txt", "md", "markdown", "rst", "tex", "bib", "log", "csv", "tsv",
    "pdf", "epub", "rtf", "docx", "xlsx", "pptx", "odt", "ods", "odp",
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "avif",
    "mp3", "m4a", "wav", "flac", "ogg", "mp4", "m4v", "mov", "webm", "mkv",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Page,
    Document,
}

/// How the system may open a file with this name. Nothing for programs, scripts,
/// code, installers, links and whatever Globe doesn't know.
pub(crate) fn kind(path: &Path) -> Option<Kind> {
    let end = path.extension()?.to_str()?.to_ascii_lowercase();
    if PAGES.contains(&end.as_str()) {
        Some(Kind::Page)
    } else {
        DOCUMENTS.contains(&end.as_str()).then_some(Kind::Document)
    }
}

/// Something to do in another program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Task {
    Open(PathBuf),
    Show(PathBuf),
    Edit(Editor, PathBuf, Option<usize>),
}

/// Opens a file of the folder `root` with the program that the system has for it.
/// Looks at the file itself first, so call it in the background.
pub(crate) fn check(root: &Path, file: &Path) -> Result<Task, String> {
    if kind(file).is_none() {
        return Err("Globe doesn’t open this kind of file, because it could run something.".into());
    }
    let start = preview::start(root, file).map_err(|e| format!("Couldn’t open the file. {e}"))?;
    // The name says text or picture, but a program is inside.
    let programs: [&[u8]; 6] = [
        b"#!",
        b"\x7fELF",
        b"\xcf\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe",
        b"\xce\xfa\xed\xfe",
        b"MZ",
    ];
    if programs.iter().any(|program| start.starts_with(program)) {
        return Err("Globe doesn’t open this file, because there is a program in it.".into());
    }
    Ok(Task::Open(root.join(file)))
}

/// The name of the system's file manager on a button.
pub(crate) const SHOW: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in folder"
};

pub(crate) fn start(task: Task, cx: &App) -> Result<(), String> {
    #[cfg(test)]
    {
        let _ = cx;
        tests::STARTED.with_borrow_mut(|started| started.push(task));
        Ok(())
    }
    #[cfg(not(test))]
    match task {
        Task::Open(file) => cx.open_with_system(&file),
        Task::Show(path) => cx.reveal_path(&path),
        Task::Edit(editor, path, line) => return editor.start(&path, line),
    }
    #[cfg(not(test))]
    Ok(())
}

/// How an editor takes the line to go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    /// `--goto file:line`, as Visual Studio Code and its relatives do.
    Goto,
    /// `file:line`
    Colon,
}

/// An editor on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Editor {
    /// What a button says.
    pub title: &'static str,
    program: PathBuf,
    line: Line,
}

struct Known {
    title: &'static str,
    /// Its command, and the app that brings one on a Mac.
    commands: &'static [&'static str],
    app: &'static str,
    line: Line,
}

/// The first one found is used. Whoever has Cursor or Zed mostly has Visual
/// Studio Code too, so that comes later.
const KNOWN: &[Known] = &[
    Known {
        title: "Open in Cursor",
        commands: &["cursor"],
        app: "Cursor.app/Contents/Resources/app/bin/cursor",
        line: Line::Goto,
    },
    Known {
        title: "Open in Windsurf",
        commands: &["windsurf"],
        app: "Windsurf.app/Contents/Resources/app/bin/windsurf",
        line: Line::Goto,
    },
    Known {
        title: "Open in Zed",
        commands: &["zed", "zeditor"],
        app: "Zed.app/Contents/MacOS/cli",
        line: Line::Colon,
    },
    Known {
        title: "Open in VS Code",
        commands: &["code"],
        app: "Visual Studio Code.app/Contents/Resources/app/bin/code",
        line: Line::Goto,
    },
    Known {
        title: "Open in VSCodium",
        commands: &["codium"],
        app: "VSCodium.app/Contents/Resources/app/bin/codium",
        line: Line::Goto,
    },
    Known {
        title: "Open in Sublime Text",
        commands: &["subl"],
        app: "Sublime Text.app/Contents/SharedSupport/bin/subl",
        line: Line::Colon,
    },
];

/// The editor that was found, for buttons and menus.
#[derive(Default)]
struct Found(Option<Editor>);
impl Global for Found {}

pub(crate) fn editor(cx: &App) -> Option<Editor> {
    cx.try_global::<Found>()?.0.clone()
}

/// Looks for an editor in the background, once.
pub(crate) fn look_for_editor(cx: &mut App) {
    cx.set_global(Found::default());
    if cx.background_executor().is_test() {
        return;
    }
    cx.spawn(async move |cx| {
        let search = async {
            // The PATH of the user's shell has the commands.
            login_shell::wait();
            let mut apps = vec![PathBuf::from("/Applications")];
            apps.extend(dirs::home_dir().map(|home| home.join("Applications")));
            Editor::find(&apps, login_shell::find)
        };
        let editor = cx.background_spawn(search).await;
        cx.update(|cx| cx.set_global(Found(editor)));
    })
    .detach();
}

impl Editor {
    fn find(apps: &[PathBuf], command: impl Fn(&str) -> Option<PathBuf>) -> Option<Self> {
        KNOWN.iter().find_map(|known| {
            let mut inside = apps.iter().map(|folder| folder.join(known.app));
            let program = inside
                .find(|program| program.is_file())
                .or_else(|| known.commands.iter().find_map(|name| command(name)))?;
            Some(Self {
                title: known.title,
                program,
                line: known.line,
            })
        })
    }

    /// What to call the program with.
    fn arguments(&self, path: &Path, line: Option<usize>) -> Vec<std::ffi::OsString> {
        let mut place = path.as_os_str().to_owned();
        let Some(line) = line else {
            return vec![place];
        };
        place.push(format!(":{line}"));
        match self.line {
            Line::Goto => vec!["--goto".into(), place],
            Line::Colon => vec![place],
        }
    }

    #[cfg_attr(test, expect(dead_code, reason = "tests start no editor"))]
    fn start(&self, path: &Path, line: Option<usize>) -> Result<(), String> {
        let mut command = Command::new(&self.program);
        globe_core::credentials::strip(&mut command);
        let mut child = command
            .args(self.arguments(path, line))
            .env("PATH", login_shell::path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // It goes on when Globe quits.
            .process_group(0)
            .spawn()
            .map_err(|e| format!("Couldn’t start the editor. {e}"))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{Editor, KNOWN, Kind, Line, Task, check, kind};
    use gpui::App;
    use std::{
        cell::RefCell,
        fs,
        path::{Path, PathBuf},
    };

    thread_local! {
        pub(super) static STARTED: RefCell<Vec<Task>> = const { RefCell::new(Vec::new()) };
    }

    /// What was handed to other programs since the last call.
    pub(crate) fn started() -> Vec<Task> {
        STARTED.take()
    }

    pub(crate) fn have_editor(cx: &mut App) -> Editor {
        let editor = Editor {
            title: "Open in Zed",
            program: "/usr/bin/zed".into(),
            line: Line::Colon,
        };
        cx.set_global(super::Found(Some(editor.clone())));
        editor
    }

    #[test]
    fn only_what_a_program_shows_is_opened() {
        for page in ["index.html", "a/PAGE.HTM", "logo.svg"] {
            assert_eq!(kind(Path::new(page)), Some(Kind::Page), "{page}");
        }
        for document in ["book.pdf", "figures/churn.PNG", "data.csv", "chapter 1.md"] {
            assert_eq!(
                kind(Path::new(document)),
                Some(Kind::Document),
                "{document}"
            );
        }
        for refused in [
            "run.command",
            "setup.sh",
            "tool.app",
            "x.desktop",
            "main.py",
            "app.js",
            "a.jar",
            "a.pkg",
            "a.dmg",
            "a.workflow",
            "a.scpt",
            "a.terminal",
            "a.webloc",
            "a.url",
            "a.fileloc",
            "a.AppImage",
            "a.exe",
            "sheet.xlsm",
            "Makefile",
            "page.html.sh",
            ".html",
        ] {
            assert_eq!(kind(Path::new(refused)), None, "{refused}");
        }
    }

    #[test]
    fn a_program_with_the_name_of_a_document_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("page.html"), "<!doctype html>").unwrap();
        fs::write(root.join("empty.txt"), "").unwrap();
        fs::write(root.join("notes.txt"), "#!/bin/sh\nrm -rf x").unwrap();
        fs::write(root.join("photo.png"), b"\x7fELF\x02").unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("a.txt"), "private").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
        for open in ["page.html", "empty.txt"] {
            let task = check(root, Path::new(open));
            assert_eq!(task, Ok(Task::Open(root.join(open))));
        }
        for refused in [
            "notes.txt",
            "photo.png",
            "link/a.txt",
            "gone.txt",
            "../x.txt",
        ] {
            assert!(check(root, Path::new(refused)).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_known_editor_opens_at_the_line() {
        let tmp = tempfile::tempdir().unwrap();
        let apps = [tmp.path().join("none"), tmp.path().to_owned()];
        assert_eq!(Editor::find(&apps, |_| None), None);
        let code = "Visual Studio Code.app/Contents/Resources/app/bin/code";
        fs::create_dir_all(tmp.path().join(code).parent().unwrap()).unwrap();
        fs::write(tmp.path().join(code), "").unwrap();
        let editor = Editor::find(&apps, |_| None).unwrap();
        assert_eq!(editor.title, "Open in VS Code");
        let file = Path::new("/a b/c.rs");
        assert_eq!(editor.arguments(file, Some(42)), ["--goto", "/a b/c.rs:42"]);
        assert_eq!(editor.arguments(file, None), ["/a b/c.rs"]);
        // On Linux only the command is there.
        let command = |name: &str| (name == "zeditor").then(|| PathBuf::from("/usr/bin/zeditor"));
        let editor = Editor::find(&[], command).unwrap();
        assert_eq!(editor.title, "Open in Zed");
        assert_eq!(editor.arguments(file, Some(7)), ["/a b/c.rs:7"]);
        assert!(
            KNOWN
                .iter()
                .all(|known| known.title.starts_with("Open in "))
        );
    }
}
