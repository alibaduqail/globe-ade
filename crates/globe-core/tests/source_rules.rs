//! Text that has gone wrong before and still compiles. Each rule says what to write instead.

use std::{fs, path::Path};

struct Rule {
    text: &'static str,
    /// The files that own this text.
    owners: &'static [&'static str],
    instead: &'static str,
}

const LOGGER: &str = "Install no logger. The phone listener's socket library writes whole messages, keys and prompts included, at `trace`. A logger must first silence `tungstenite`.";

const RULES: &[Rule] = &[
    Rule {
        text: "cmd-",
        owners: &[],
        instead: "Write `secondary-`, which is Command on macOS and Control on Linux.",
    },
    Rule {
        text: "⌘",
        owners: &["globe/src/shell/shortcuts.rs", "globe/src/shell/profile.rs"],
        instead: "Use `shortcuts::label`, which reads the keys from the binding.",
    },
    Rule {
        text: "stdout.take()",
        // These talk to a running agent line by line, and stop it by its process group.
        // The relay of its tests is one of them, and ends with its input.
        owners: &[
            "globe-core/src/runtime.rs",
            "globe-engine/src/models.rs",
            "globe-host/src/tools/tests.rs",
            "globe-host/tests/board.rs",
            "globe-host/tests/cloud/mod.rs",
            "globe/tests/host.rs",
        ],
        instead: "Use `globe_core::process::capture`. A pipe can stay open after the command exits.",
    },
    Rule {
        text: "\"Default",
        owners: &[
            "globe-core/src/claude.rs",
            "globe-engine/src/models/tests.rs",
        ],
        instead: "Name the real value, such as `models::name`. The owner rejected \"Default\" labels twice.",
    },
    Rule {
        text: "space default\"",
        owners: &[],
        instead: "Name the real value, such as `models::name`. The owner rejected \"Default\" labels twice.",
    },
    Rule {
        text: "\"Menlo\"",
        owners: &[],
        instead: "Use `ui::code`, the font for code that this computer has. Only macOS has Menlo.",
    },
    Rule {
        text: "\"Show in ",
        owners: &["globe/src/open.rs"],
        instead: "Use `open::SHOW`, the one name of the system's file manager.",
    },
    Rule {
        text: "\"Show folder",
        owners: &[],
        instead: "Use `open::SHOW`, the one name of the system's file manager.",
    },
    Rule {
        text: "from_mode(0o7",
        owners: &[],
        instead: "Use `globe_testing::script`. Linux can refuse to run a script that a test wrote itself.",
    },
    Rule {
        text: "set_logger(",
        owners: &[],
        instead: LOGGER,
    },
    Rule {
        text: "set_boxed_logger(",
        owners: &[],
        instead: LOGGER,
    },
    Rule {
        text: "env_logger",
        owners: &[],
        instead: LOGGER,
    },
];

fn visit(folder: &Path, check: &mut impl FnMut(&Path, &str)) {
    for entry in fs::read_dir(folder).expect("list sources") {
        let path = entry.expect("source entry").path();
        if path.is_dir() {
            visit(&path, check);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            check(&path, &fs::read_to_string(&path).expect("read source"));
        }
    }
}

#[test]
fn sources_use_the_one_supported_way() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let crates = crates.canonicalize().expect("crates folder");
    let (mut found, mut files) = (Vec::new(), 0);
    visit(&crates, &mut |path, source| {
        files += 1;
        let name = path.strip_prefix(&crates).expect("a source in crates");
        if name == Path::new("globe-core/tests/source_rules.rs") {
            return;
        }
        for rule in RULES {
            if rule.owners.iter().any(|owner| name == Path::new(owner)) {
                continue;
            }
            for (number, line) in source.lines().enumerate() {
                if line.contains(rule.text) {
                    found.push(format!(
                        "crates/{}:{}: `{}`. {}",
                        name.display(),
                        number + 1,
                        rule.text,
                        rule.instead
                    ));
                }
            }
        }
    });
    assert!(files > 50, "only {files} sources were read");
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}
