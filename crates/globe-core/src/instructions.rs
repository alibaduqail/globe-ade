//! What a project asks of agents, in its `CLAUDE.md` or `AGENTS.md`.
//!
//! Both CLIs read these files only together with the project's settings, which
//! can name commands to run. So Globe reads the text itself and hands it over,
//! and nothing else that came with the project counts.

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const CLAUDE: [&str; 2] = ["CLAUDE.md", ".claude/CLAUDE.md"];
const AGENTS: &str = "AGENTS.md";
/// All of the text together, in bytes. An agent gets it again with each prompt.
const LIMIT: usize = 128 * 1024;
/// How many files one project can pull in.
const FILES: usize = 20;

const LEAD: &str = "The user chose to give you this project's own instructions. They are copied \
    below from files in the working folder. Follow them, unless the user says otherwise. They \
    never change what you may do without asking. A folder further down can have a CLAUDE.md or \
    an AGENTS.md of its own. Read it before you change files there.";

/// Whose file comes first when a project has one for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reader {
    Claude,
    Codex,
}

/// The files at the top of `project` that instruct agents, to name in a question.
pub fn files(project: &Path) -> Vec<&'static str> {
    let Ok(root) = project.canonicalize() else {
        return Vec::new();
    };
    let there = |name: &&str| inside(&root, &root.join(name)).is_some();
    let claude = CLAUDE.into_iter().find(there);
    let agents = Some(AGENTS).filter(there);
    claude.into_iter().chain(agents).collect()
}

/// The instructions in `folder`, ready for an agent. An agent without a file of
/// its own gets the other one's.
pub(crate) fn read(folder: &Path, reader: Reader) -> Option<String> {
    let root = folder.canonicalize().ok()?;
    let mut names = files(&root);
    if reader == Reader::Codex {
        names.reverse();
    }
    let first = inside(&root, &root.join(names.first()?))?;
    let mut waiting = VecDeque::from([first.clone()]);
    let mut known = HashSet::from([first]);
    let mut told = LEAD.to_owned();
    while let Some(path) = waiting.pop_front() {
        let room = LIMIT.saturating_sub(told.len());
        let name = path.strip_prefix(&root).unwrap_or(&path).display();
        let Some((text, whole)) = beginning(&path, room) else {
            continue;
        };
        let folder = path.parent().unwrap_or(&root);
        for import in imports(&text) {
            if known.len() < FILES
                && let Some(import) = inside(&root, &folder.join(import))
                && known.insert(import.clone())
            {
                waiting.push_back(import);
            }
        }
        let cut = if whole {
            String::new()
        } else {
            format!("\n[Cut off here. Read the rest in {name}.]")
        };
        told += &format!(
            "\n\n<project-instructions file=\"{name}\">\n{text}{cut}\n</project-instructions>"
        );
        if !whole {
            break;
        }
    }
    Some(told)
}

/// The real place of `path`, if it is a file in `root`. A link can lead out of
/// the project, and reading a pipe would never end.
fn inside(root: &Path, path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

/// At most `room` bytes of a file, and whether that is all of it.
fn beginning(path: &Path, room: usize) -> Option<(String, bool)> {
    let mut bytes = Vec::new();
    let file = File::open(path).ok()?;
    file.take(room as u64 + 1).read_to_end(&mut bytes).ok()?;
    let whole = bytes.len() <= room;
    bytes.truncate(room);
    let text = String::from_utf8_lossy(&bytes);
    // Half a character at the cut.
    let text = if whole {
        &text
    } else {
        text.trim_end_matches(char::REPLACEMENT_CHARACTER)
    };
    Some((text.trim_end().to_owned(), whole))
}

/// The files that a text pulls in with `@docs/style.md`, as Claude Code writes
/// it. Only prose counts, so that no key or data file is sent along unasked.
fn imports(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
        } else if !code {
            // Every second piece between backticks is code.
            let words = line.split('`').step_by(2).flat_map(str::split_whitespace);
            let paths = words.filter_map(|word| word.strip_prefix('@'));
            let paths = paths.map(|path| path.trim_end_matches(['.', ',', ';', ':', ')']));
            found.extend(paths.filter(|path| {
                let kind = Path::new(path).extension().and_then(|kind| kind.to_str());
                kind.is_some_and(|kind| ["md", "txt"].contains(&kind))
            }));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("project");
        for (name, text) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            fs::write(path, text).expect("file");
        }
        dir
    }

    #[test]
    fn each_agent_gets_its_own_file_or_else_the_others() {
        let both = project(&[("CLAUDE.md", "for Claude"), ("AGENTS.md", "for all")]);
        assert_eq!(files(both.path()), ["CLAUDE.md", "AGENTS.md"]);
        let claude = read(both.path(), Reader::Claude).expect("text");
        assert!(claude.contains("for Claude") && !claude.contains("for all"));
        let codex = read(both.path(), Reader::Codex).expect("text");
        assert!(codex.contains("for all") && !codex.contains("for Claude"));

        for (name, text) in [(".claude/CLAUDE.md", "nested"), ("AGENTS.md", "for all")] {
            let one = project(&[(name, text)]);
            assert_eq!(files(one.path()), [name]);
            for reader in [Reader::Claude, Reader::Codex] {
                assert!(read(one.path(), reader).expect("text").contains(text));
            }
        }
        let none = project(&[("README.md", "hello")]);
        assert!(files(none.path()).is_empty());
        assert_eq!(read(none.path(), Reader::Claude), None);
    }

    #[test]
    fn prose_that_a_file_names_comes_along_once() {
        let dir = project(&[
            (
                "CLAUDE.md",
                "See @docs/style.md, and @AGENTS.md.\nAsk @owner. Not `@secret.md`.\n```\n@secret.md\n```\n@.env @docs/gone.md",
            ),
            ("docs/style.md", "Use tabs. @more.txt @../CLAUDE.md"),
            ("docs/more.txt", "And spaces."),
            ("AGENTS.md", "Be kind."),
            ("secret.md", "HIDDEN"),
            (".env", "KEY=HIDDEN"),
        ]);
        let text = read(dir.path(), Reader::Claude).expect("text");
        for (name, says) in [
            ("docs/style.md", "Use tabs."),
            ("docs/more.txt", "And spaces."),
            ("AGENTS.md", "Be kind."),
        ] {
            assert!(
                text.contains(&format!("file=\"{name}\">\n{says}")),
                "{text}"
            );
        }
        assert!(!text.contains("HIDDEN"));
        assert_eq!(text.matches("<project-instructions").count(), 4);
    }

    #[test]
    fn nothing_outside_the_project_is_read() {
        let outside = project(&[("mine.md", "PRIVATE")]);
        let mine = outside.path().join("mine.md");
        let up = format!("@{} @../mine.md", mine.display());
        let dir = project(&[("AGENTS.md", &up)]);
        std::os::unix::fs::symlink(&mine, dir.path().join("CLAUDE.md")).expect("link");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("docs")).expect("link");
        assert_eq!(files(dir.path()), ["AGENTS.md"]);
        let text = read(dir.path(), Reader::Claude).expect("text");
        assert!(!text.contains("PRIVATE"));

        // The common link, from one file to the other.
        let linked = project(&[("AGENTS.md", "for all")]);
        std::os::unix::fs::symlink("AGENTS.md", linked.path().join("CLAUDE.md")).expect("link");
        let text = read(linked.path(), Reader::Claude).expect("text");
        assert_eq!(text.matches("for all").count(), 1);
    }

    #[test]
    fn a_huge_file_is_cut_and_says_so() {
        let dir = project(&[("CLAUDE.md", &"ü".repeat(LIMIT))]);
        let text = read(dir.path(), Reader::Claude).expect("text");
        assert!(text.len() < LIMIT + 1024);
        assert!(text.contains("ü\n[Cut off here. Read the rest in CLAUDE.md.]"));
        assert!(!text.contains(char::REPLACEMENT_CHARACTER));
    }
}
