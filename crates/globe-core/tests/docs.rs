//! The docs agents read first may only say things that a change in this
//! repository can make wrong.

use std::fs;
use std::path::{Path, PathBuf};

/// Each phrase went stale here while nobody had a reason to open the file.
const MOVES_ON_ITS_OWN: [&str; 4] = ["pull request #", "pr #", "`main` at commit", "last updated"];

fn pages(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).expect("docs folder") {
        let path = entry.expect("docs entry").path();
        if path.is_dir() {
            pages(&path, found);
        } else if path.extension().is_some_and(|e| e == "md") {
            found.push(path);
        }
    }
}

#[test]
fn docs_state_nothing_that_changes_outside_the_repository() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = [
        "AGENTS.md",
        "CLAUDE.md",
        "CONTRIBUTING.md",
        "README.md",
        "SYSTEM_DESIGN.md",
    ]
    .map(|name| root.join(name))
    .to_vec();
    pages(&root.join(".claude/skills"), &mut files);

    let mut stale = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("doc");
        for (i, line) in text.lines().enumerate() {
            let line = line.to_lowercase();
            for phrase in MOVES_ON_ITS_OWN.iter().filter(|p| line.contains(**p)) {
                let name = file.strip_prefix(&root).expect("inside the repository");
                stale.push(format!("{}:{} says {phrase:?}", name.display(), i + 1));
            }
        }
    }
    assert!(
        stale.is_empty(),
        "{stale:#?}\nGitHub and `git log` keep these up to date, and a doc can't. \
         Describe what the code does instead, and name a file or a decision."
    );
}
