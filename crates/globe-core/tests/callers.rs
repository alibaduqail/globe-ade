//! The compiler reports unused code only when it is private. This test covers
//! what `globe-core` exports, where a function nobody calls looks supported.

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
fn everything_globe_core_exports_is_used_outside_tests() {
    let core = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (mut exports, mut all) = (String::new(), String::new());
    shipped(&core.join("src"), &mut exports);
    shipped(&core.join("../globe/src"), &mut all);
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
        unused.extend(exported(line, &attributes).filter(|name| uses[name] == 1));
        if !line.is_empty() {
            attributes.clear();
        }
    }
    assert!(
        unused.is_empty(),
        "globe-core exports {unused:?}, but neither crate uses them outside tests. \
         Delete each one or call it from the app. To add a parameter, change the \
         function instead of adding a second one. Put a helper that only tests need \
         behind the `test-support` feature."
    );
}
