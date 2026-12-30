//! The compiler reports unused code only when it is private. This test covers
//! what the library crates export, where a function nobody calls looks supported.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// The code that ships, without comments and tests.
fn shipped(folder: &Path, code: &mut String) {
    for entry in fs::read_dir(folder).expect("source folder") {
        let path = entry.expect("source entry").path();
        let name = path.file_stem().and_then(|n| n.to_str()).expect("name");
        if matches!(name, "tests" | "perf") {
            continue;
        }
        if path.is_dir() {
            shipped(&path, code);
            continue;
        }
        let text = fs::read_to_string(&path).expect("source file");
        let text = text.split("#[cfg(test)]\nmod tests {").next();
        for line in text.expect("first part").lines() {
            code.push_str(line.split("//").next().expect("code before a comment"));
            code.push('\n');
        }
    }
}

fn words(code: &str) -> impl Iterator<Item = &str> {
    code.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
}

/// The name a line exports, unless only tests can see it.
fn exported<'a>(line: &'a str, attributes: &[&str]) -> Option<&'a str> {
    if attributes.iter().any(|a| a.contains("test-support")) {
        return None;
    }
    let mut words = words(line.strip_prefix("pub ")?);
    let kind = words.find(|word| !matches!(*word, "async" | "unsafe"))?;
    let name = words.next()?;
    match kind {
        "const" if name == "fn" => words.next(),
        "fn" | "const" | "static" | "struct" | "enum" | "trait" | "type" => Some(name),
        _ => None,
    }
}

#[test]
fn everything_the_libraries_export_is_used_outside_tests() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let (mut exports, mut all) = (String::new(), String::new());
    shipped(&crates.join("globe-core/src"), &mut exports);
    shipped(&crates.join("globe-engine/src"), &mut exports);
    shipped(&crates.join("globe/src"), &mut all);
    // The listener for the phone app calls the engine as the app does.
    shipped(&crates.join("globe-remote/src"), &mut all);
    // Direct protocol clients read projects and submit through the same engine.
    shipped(&crates.join("t3-host/src"), &mut all);
    // The process that owns the engine when the app runs.
    shipped(&crates.join("globe-host/src"), &mut all);
    all.push_str(&exports);

    let mut uses = HashMap::<&str, usize>::new();
    for word in words(&all) {
        *uses.entry(word).or_default() += 1;
    }
    let (mut unused, mut attributes) = (Vec::new(), Vec::new());
    for line in exports.lines().map(str::trim) {
        if line.starts_with("#[") {
            attributes.push(line);
            continue;
        }
        let lonely = |name: &&str| uses[name] == 1;
        unused.extend(exported(line, &attributes).filter(lonely));
        if !line.is_empty() {
            attributes.clear();
        }
    }
    assert!(
        unused.is_empty(),
        "globe-core or globe-engine exports {unused:?}, but no crate uses them outside tests. \
         Delete each one or call it from the app. To add a parameter, change the \
         function instead of adding a second one. Put a helper that only tests need \
         behind the `test-support` feature."
    );
}
