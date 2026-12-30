#![allow(clippy::disallowed_methods)]

use super::{Method, query};
use crate::Fault;
use globe_core::git::{self, Stop};
use globe_engine::{
    archive::Worker,
    engine::{Engine, Space},
    history::{Record, Visibility},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", dir)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

struct Fixture {
    engine: Engine,
    space: Space,
    repo: PathBuf,
    profile: PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("checkout");
        let project = repo.join("app");
        fs::create_dir_all(&project).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("sibling.txt"), "outside the project").unwrap();
        fs::write(project.join("hello.txt"), "first version\n").unwrap();
        fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "fixture"]);
        let space = Space {
            root: project,
            name: "Selected".into(),
            model: Default::default(),
            symbol: String::new(),
            colors: (0, 0),
            instructions: None,
        };
        let profile = root.join("profile");
        fs::create_dir(&profile).unwrap();
        let alias = root.join("alias");
        symlink(&profile, &alias).unwrap();
        let engine = Engine::new(Some(Worker::start(alias.clone())));
        engine.set_spaces(vec![space.clone()]);
        engine.load(&space.root, space.model.clone()).unwrap();
        Self {
            engine,
            space,
            repo,
            profile: alias,
            _temp: temp,
        }
    }

    fn read(&self, cwd: &Path, name: &str) -> Result<Value, Fault> {
        query(
            &self.engine,
            &self.space,
            json!({"cwd":cwd,"relativePath":name}),
            Method::Read,
            None,
            &Stop::default(),
        )
    }

    fn search(&self, cwd: &Path, text: &str, limit: usize) -> Result<Value, Fault> {
        query(
            &self.engine,
            &self.space,
            json!({"cwd":cwd,"query":text,"limit":limit,"kind":"file"}),
            Method::Search,
            None,
            &Stop::default(),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

#[test]
fn content_search_uses_utf16_ranges_and_limits_the_number_of_matching_lines() {
    let f = Fixture::new();
    let root = &f.space.root;
    fs::write(root.join("hello.txt"), "😀 café café caféine\r\ncafé\r\n").unwrap();
    let find = |query: &str, use_regex: bool| {
        super::query(
            &f.engine,
            &f.space,
            json!({"cwd":root, "query":query, "limit":1,
            "caseSensitive":false,"wholeWord":true,"useRegex":use_regex}),
            Method::Contents,
            None,
            &Stop::default(),
        )
        .unwrap()
    };
    let literal = find("CAFÉ", false);
    assert_eq!(
        literal,
        json!({
            "matches":[{"path":"hello.txt","lineNumber":1,"lineContent":"😀 café café caféine",
                "matchRanges":[{"start":3,"end":7},{"start":8,"end":12}]}],
            "truncated":true
        })
    );
    assert_eq!(find("caf[é]", true), literal);
    assert!(find("a{10000000}", true)["regexFallbackError"].is_string());
    fs::write(root.join("hello.txt"), "x".repeat(8192)).unwrap();
    let huge = find("x+", true);
    assert_eq!(huge["matches"], json!([]));
    assert_eq!(huge["truncated"], true);
}

#[test]
fn directory_views_only_include_ancestors_of_readable_tracked_files() {
    let f = Fixture::new();
    let root = &f.space.root;
    fs::create_dir_all(root.join("src/icons")).unwrap();
    fs::write(root.join("src/note.txt"), "demo").unwrap();
    fs::write(root.join("src/icons/mark.PNG"), "demo").unwrap();
    fs::create_dir(root.join("links")).unwrap();
    symlink(root.join("hello.txt"), root.join("links/private")).unwrap();
    git(&f.repo, &["add", "-A"]);
    fs::create_dir(root.join("secrets")).unwrap();
    fs::write(root.join("secrets/file"), "private").unwrap();
    let run = |method, mut payload: Value| {
        payload["cwd"] = json!(root);
        query(&f.engine, &f.space, payload, method, None, &Stop::default()).unwrap()["entries"]
            .take()
    };
    assert_eq!(
        run(Method::List, json!({"directoryPath":""})),
        json!([{"kind":"directory","path":"src"},{"kind":"file","path":"hello.txt"}])
    );
    assert_eq!(
        run(Method::List, json!({"directoryPath":"src"})),
        json!([{"kind":"directory","path":"src/icons"},{"kind":"file","path":"src/note.txt"}])
    );
    assert_eq!(
        run(
            Method::Search,
            json!({"query":"ico","limit":8,"kind":"directory"})
        ),
        json!([{"kind":"directory","path":"src/icons"}])
    );
    assert_eq!(
        run(
            Method::Search,
            json!({"query":"","limit":8,"imageOnly":true})
        ),
        json!([{"kind":"file","path":"src/icons/mark.PNG"}])
    );
    fs::remove_file(root.join("src/icons/mark.PNG")).unwrap();
    assert_eq!(
        run(Method::List, json!({"directoryPath":"src"})),
        json!([{"kind":"file","path":"src/note.txt"}])
    );
}

#[test]
fn lists_only_current_index_files_within_the_project_and_reads_working_text() {
    let f = Fixture::new();
    let root = &f.space.root;
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/Two words.rs"), "staged").unwrap();
    git(&f.repo, &["add", "-A"]);
    fs::write(root.join("src/Two words.rs"), "🦀\r\n").unwrap();
    fs::write(root.join("extra.rs"), "untracked").unwrap();
    fs::write(root.join("trace.log"), "ignored").unwrap();
    assert_eq!(
        f.search(root, "", 1).unwrap(),
        json!({
            "entries":[{"kind":"file","path":"hello.txt"}], "truncated":true
        })
    );
    assert_eq!(
        f.search(root, "  SRC/TWO  ", 1).unwrap(),
        json!({
            "entries":[{"kind":"file","path":"src/Two words.rs"}], "truncated":false
        })
    );
    assert_eq!(
        f.read(root, "src/Two words.rs").unwrap(),
        json!({
            "relativePath":"src/Two words.rs","contents":"🦀\r\n","byteLength":6,"truncated":false,
            "readOnly":true
        })
    );
    for name in ["trace.log", "extra.rs", "sibling.txt", "src", "*.txt"] {
        assert_eq!(f.read(root, name), Err(Fault::Missing), "{name}");
    }
    git(
        &f.repo,
        &["rm", "--cached", "-q", "-f", "app/src/Two words.rs"],
    );
    assert_eq!(f.read(root, "src/Two words.rs"), Err(Fault::Missing));
    assert_eq!(
        f.search(root, "", 200).unwrap(),
        json!({
            "entries":[{"kind":"file","path":"hello.txt"}], "truncated":false
        })
    );
}

#[test]
fn refuses_aliases_traversal_unused_wire_options_and_removed_projects() {
    let f = Fixture::new();
    let root = &f.space.root;
    for cwd in [&f.repo, &root.join("."), &root.join("child"), &f.profile] {
        assert_eq!(f.read(cwd, "hello.txt"), Err(Fault::Denied), "{cwd:?}");
        assert_eq!(f.search(cwd, "", 1), Err(Fault::Denied), "{cwd:?}");
    }
    for name in [
        "/etc/hosts",
        "",
        "a/../hello.txt",
        "./hello.txt",
        "a//b",
        "a/",
        "../sibling.txt",
        "nested/.Git/config",
        ".git/HEAD",
        "a\nb",
        "a\0b",
        r"C:\file",
        r"..\file",
        r"\\server\file",
    ] {
        assert_eq!(f.read(root, name), Err(Fault::Invalid), "{name:?}");
    }
    assert_eq!(f.read(root, &"🦀".repeat(2049)), Err(Fault::Invalid));
    for limit in [0, 201] {
        assert_eq!(f.search(root, "", limit), Err(Fault::Invalid));
    }
    assert_eq!(f.search(root, &"🦀".repeat(129), 1), Err(Fault::Invalid));
    for (read, body) in [
        (Method::Read, json!([root, "hello.txt"])),
        (Method::Search, json!([root, "", 1, "file"])),
        (
            Method::Read,
            json!({"cwd":root,"relativePath":"hello.txt","encoding":"base64"}),
        ),
        (
            Method::Read,
            json!({"cwd":root,"relativePath":"hello.txt","allowMissing":true}),
        ),
        (
            Method::Search,
            json!({"cwd":root,"kind":"link","query":"","limit":1}),
        ),
        (
            Method::Search,
            json!({"cwd":root,"kind":"file","imageOnly":"yes","query":"","limit":1}),
        ),
    ] {
        assert_eq!(
            query(&f.engine, &f.space, body, read, None, &Stop::default()),
            Err(Fault::Invalid)
        );
    }
    let stopped = Stop::default();
    stopped.now();
    let body = json!({"cwd":root,"relativePath":"hello.txt"});
    assert_eq!(
        query(&f.engine, &f.space, body, Method::Read, None, &stopped),
        Err(Fault::Unavailable)
    );
    f.engine.set_spaces(Vec::new());
    assert_eq!(f.read(root, "hello.txt"), Err(Fault::Denied));
}

#[test]
fn neither_search_nor_read_follows_links_or_opens_special_files() {
    let f = Fixture::new();
    let root = &f.space.root;
    fs::create_dir(root.join("nested")).unwrap();
    for name in ["hard", "pipe", "deleted", "redirect", "nested/sibling.txt"] {
        fs::write(root.join(name), "placeholder").unwrap();
    }
    symlink("hello.txt", root.join("link-in-index")).unwrap();
    git(&f.repo, &["add", "-A"]);
    for name in ["hard", "pipe", "deleted", "redirect", "link-in-index"] {
        fs::remove_file(root.join(name)).unwrap();
    }
    fs::write(root.join("link-in-index"), "now a regular file").unwrap();
    fs::hard_link(f.repo.join("sibling.txt"), root.join("hard")).unwrap();
    symlink("../sibling.txt", root.join("redirect")).unwrap();
    fs::rename(root.join("nested"), root.join("old")).unwrap();
    symlink("..", root.join("nested")).unwrap();
    assert!(
        Command::new("/usr/bin/mkfifo")
            .arg(root.join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        f.search(root, "", 200).unwrap(),
        json!({
            "entries":[{"kind":"file","path":"hello.txt"}], "truncated":false
        })
    );
    let private = [
        "hard",
        "pipe",
        "deleted",
        "redirect",
        "link-in-index",
        "nested/sibling.txt",
    ];
    for name in private {
        assert!(f.read(root, name).is_err(), "{name}");
    }
    let paths = private.map(|name| root.join(name));
    let metadata = query(
        &f.engine,
        &f.space,
        json!({"paths":paths}),
        Method::Metadata,
        None,
        &Stop::default(),
    )
    .unwrap();
    assert_eq!(metadata["entries"], json!(vec![Value::Null; private.len()]));
}

#[test]
fn replacing_a_registered_projects_parent_with_a_link_revokes_reads() {
    let f = Fixture::new();
    let moved = f.repo.with_file_name("moved");
    fs::rename(&f.repo, &moved).unwrap();
    symlink(&moved, &f.repo).unwrap();
    assert_eq!(f.read(&f.space.root, "hello.txt"), Err(Fault::Unavailable));
}

#[test]
fn keeps_complete_utf8_characters_and_reports_the_full_size() {
    let f = Fixture::new();
    let root = &f.space.root;
    let file = root.join("hello.txt");
    for data in [&b"a\0b"[..], &[0xff], &[0xf0, 0x9f]] {
        fs::write(&file, data).unwrap();
        assert_eq!(f.read(root, "hello.txt"), Err(Fault::Unsupported));
    }
    let prefix = "a".repeat(512 * 1024 - 1);
    fs::write(&file, format!("{prefix}🦀")).unwrap();
    let found = f.read(root, "hello.txt").unwrap();
    assert_eq!(found["contents"], prefix);
    assert_eq!(found["byteLength"], 512 * 1024 + 3);
    assert_eq!(found["truncated"], true);
    fs::write(&file, format!("{prefix}x")).unwrap();
    assert_eq!(f.read(root, "hello.txt").unwrap()["truncated"], false);
}

#[test]
fn follows_only_a_visible_threads_published_worktree_and_never_its_parent() {
    let f = Fixture::new();
    let mut record = Record::new(f.space.root.clone());
    record
        .session
        .import_exchange("Question".into(), "Answer".into());
    let root = f.profile.join("worktrees").join(&record.id);
    let tree = git::create(&f.space.root, &root, "preview", None, &Stop::default()).unwrap();
    let cwd = root.join(&tree.subdir);
    fs::write(cwd.join("hello.txt"), "changed in copy").unwrap();
    assert_eq!(f.read(&cwd, "hello.txt"), Err(Fault::Denied));
    let handle = f
        .engine
        .adopt(record.in_worktree(tree), f.space.model.clone());
    assert_eq!(
        f.read(&cwd, "hello.txt").unwrap()["contents"],
        "changed in copy"
    );
    assert_eq!(
        f.read(&f.space.root, "hello.txt").unwrap()["contents"],
        "first version\n"
    );
    assert_eq!(f.read(&root, "sibling.txt"), Err(Fault::Denied));
    assert_eq!(
        f.read(&cwd.canonicalize().unwrap(), "hello.txt"),
        Err(Fault::Denied)
    );
    handle.desk_with(|thread| thread.record_mut().visibility = Visibility::Archived);
    assert_eq!(f.search(&cwd, "", 1), Err(Fault::Denied));
    handle.desk_with(|thread| thread.record_mut().visibility = Visibility::Visible);
    fs::rename(&cwd, root.join("renamed")).unwrap();
    assert_eq!(f.read(&cwd, "sibling.txt"), Err(Fault::Stale));
    handle.close();
    assert_eq!(f.read(&cwd, "hello.txt"), Err(Fault::Denied));
}

impl Fixture {
    fn preview(&self, edits: &super::Edits, path: &str) -> Value {
        query(
            &self.engine,
            &self.space,
            json!({"cwd":self.space.root,"relativePath":path}),
            Method::Read,
            Some(edits),
            &Stop::default(),
        )
        .unwrap()
    }
    fn save(&self, edits: &super::Edits, request: &Value) -> Result<Value, Fault> {
        edits.save(&self.engine, &self.space, request.clone(), &Stop::default())
    }
    fn write_request(&self, original: &str, new: &str) -> Value {
        json!({"cwd":self.space.root,"relativePath":"hello.txt","ifRevisions":[globe_core::workspace_files::revision(original)],"contents":new})
    }
}

#[test]
fn conditional_saves_need_a_complete_read_on_the_same_connection() {
    let f = Fixture::new();
    let edits = super::Edits::default();
    let file = f.space.root.join("hello.txt");
    let before = "\u{feff}α 🌐\r\n";
    let after = "\u{feff}Café 🌐\r\nA second line\r\n";
    fs::write(&file, before).unwrap();
    let request = f.write_request(before, after);
    assert_eq!(f.save(&edits, &request), Err(Fault::Stale));
    let view = f.preview(&edits, "hello.txt");
    assert_eq!(view["contents"], before);
    assert_eq!(view["readOnly"], false);
    assert_eq!(
        f.save(&super::Edits::default(), &request),
        Err(Fault::Stale)
    );
    assert_eq!(
        edits.save(&f.engine, &f.space, request.clone(), &{
            let stop = Stop::default();
            stop.now();
            stop
        }),
        Err(Fault::Unavailable)
    );
    for invalid in [
        "mixed\r\nlines\n",
        "\u{feff}no\rreturns",
        "\u{feff}a\0b",
        "lost the mark\r\n",
    ] {
        assert_eq!(
            f.save(&edits, &f.write_request(before, invalid)),
            Err(Fault::Invalid)
        );
    }
    let mut bad_revision = request.clone();
    bad_revision["ifRevisions"] = json!(["bad"]);
    assert_eq!(f.save(&edits, &bad_revision), Err(Fault::Stale));
    bad_revision.as_object_mut().unwrap().remove("ifRevisions");
    assert_eq!(f.save(&edits, &bad_revision), Err(Fault::Invalid));
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    assert_eq!(
        f.save(&edits, &request),
        Ok(json!({"relativePath":"hello.txt"}))
    );
    let metadata = fs::metadata(&file).unwrap();
    assert!(f.save(&edits, &request).is_ok());
    assert!(super::same(&metadata, &fs::metadata(&file).unwrap()));
    assert_eq!(fs::read_to_string(&file).unwrap(), after);
    assert!(f.save(&edits, &f.write_request(after, before)).is_ok());
    assert_eq!(fs::read_to_string(file).unwrap(), before);
}

#[test]
fn a_server_save_cannot_follow_an_identical_file_to_a_different_branch_or_name() {
    let f = Fixture::new();
    let edits = super::Edits::default();
    let file = f.space.root.join("hello.txt");
    let original = "first version\n";
    let request = f.write_request(original, "later\n");
    assert_eq!(f.preview(&edits, "hello.txt")["readOnly"], false);
    git(&f.repo, &["switch", "-qc", "other"]);
    assert_eq!(f.save(&edits, &request), Err(Fault::Stale));
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    f.preview(&edits, "hello.txt");
    fs::rename(&file, f.space.root.join("prior.txt")).unwrap();
    fs::write(&file, original).unwrap();
    assert_eq!(f.save(&edits, &request), Err(Fault::Stale));
    f.preview(&edits, "hello.txt");
    fs::write(&file, "An agent changed this.\n").unwrap();
    assert_eq!(f.save(&edits, &request), Err(Fault::Stale));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "An agent changed this.\n"
    );
    fs::remove_file(&file).unwrap();
    assert!(f.save(&edits, &request).is_err());
    assert!(!file.exists());
    let outside = f.repo.join("sibling.txt");
    symlink(&outside, &file).unwrap();
    assert!(f.save(&edits, &request).is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "outside the project");
}

#[test]
fn untracked_or_partial_files_and_unsupported_write_options_never_replace_text() {
    let f = Fixture::new();
    let edits = super::Edits::default();
    let file = f.space.root.join("hello.txt");
    let original = "first version\n";
    let request = f.write_request(original, "later\n");
    f.preview(&edits, "hello.txt");
    for path in [
        ".git/config",
        "../sibling.txt",
        "/other",
        ".Git/HEAD",
        "hello.txt/",
        "a//b",
    ] {
        let mut bad = request.clone();
        bad["relativePath"] = json!(path);
        assert_eq!(f.save(&edits, &bad), Err(Fault::Invalid));
    }
    let mut encoded = request.clone();
    encoded["encoding"] = json!("base64");
    assert_eq!(f.save(&edits, &encoded), Err(Fault::Invalid));
    let mut large = request.clone();
    large["contents"] = json!("x\n".repeat(256 * 1024 + 1));
    assert_eq!(f.save(&edits, &large), Err(Fault::Invalid));
    let mut unchecked = request.clone();
    unchecked["ifRevisions"] = json!([]);
    assert_eq!(f.save(&edits, &unchecked), Err(Fault::Invalid));
    let long = "large\n".repeat(100_000);
    fs::write(&file, &long).unwrap();
    let cut = f.preview(&edits, "hello.txt");
    assert_eq!(cut["readOnly"], true);
    assert_eq!(cut["truncated"], true);
    assert_eq!(f.save(&edits, &request), Err(Fault::Stale));
    fs::write(&file, original).unwrap();
    f.preview(&edits, "hello.txt");
    git(&f.space.root, &["rm", "--cached", "-q", "hello.txt"]);
    assert_eq!(f.save(&edits, &request), Err(Fault::Stale));
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
}
