use globe_core::process::{Leftovers, Limit, capture};
use serde::{Deserialize, de::IgnoredAny};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

pub(crate) struct Discovery {
    pub projects: Vec<Candidate>,
    pub other_folders: Vec<Candidate>,
    pub errors: Vec<&'static str>,
}

pub(crate) struct Candidate {
    pub root: PathBuf,
    pub sources: Vec<&'static str>,
}

pub(crate) fn discover() -> Discovery {
    match dirs::home_dir() {
        Some(home) => discover_in(&home),
        None => Discovery {
            projects: Vec::new(),
            other_folders: Vec::new(),
            errors: vec!["T3 Code", "Claude Code", "Codex"],
        },
    }
}

fn discover_in(home: &Path) -> Discovery {
    #[derive(Default)]
    struct Registration {
        sources: Vec<&'static str>,
        explicit: bool,
    }

    let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    let mut roots = BTreeMap::<PathBuf, Registration>::new();
    let mut errors = Vec::new();
    for (name, file, read, explicit) in [
        ("T3 Code", ".t3/userdata/statev2.sqlite", t3 as Reader, true),
        ("Claude Code", ".claude.json", claude, false),
        ("Codex", ".codex", codex, true),
        ("Codex", ".codex/config.toml", codex_config, false),
    ] {
        let file = home.join(file);
        let paths = match file.try_exists() {
            Ok(false) => continue,
            Ok(true) => read(&file),
            Err(_) => Err(()),
        };
        let Ok(paths) = paths else {
            if !errors.contains(&name) {
                errors.push(name);
            }
            continue;
        };
        for path in paths {
            if !path.is_absolute() {
                continue;
            }
            let Ok(root) = path.canonicalize() else {
                continue;
            };
            if root == home || root.parent().is_none() || !root.is_dir() {
                continue;
            }
            let registration = roots.entry(root).or_default();
            registration.explicit |= explicit;
            if !registration.sources.contains(&name) {
                registration.sources.push(name);
            }
        }
    }
    let mut by_name = BTreeMap::new();
    let mut other_folders = Vec::new();
    let mut roots = roots.into_iter().peekable();
    while let Some((root, registration)) = roots.next() {
        // Path ordering puts any descendants immediately after their parent.
        let has_descendants = roots
            .peek()
            .is_some_and(|(next, _)| next.starts_with(&root));
        let project = !generated_folder(&home, &root)
            && (registration.explicit || has_project_markers(&root, has_descendants));
        let candidate = Candidate {
            root,
            sources: registration.sources,
        };
        if project {
            let name = candidate.root.file_name().unwrap_or_default().to_owned();
            by_name
                .entry(name)
                .or_insert_with(Vec::new)
                .push((registration.explicit, candidate));
        } else {
            other_folders.push(candidate);
        }
    }
    let mut projects = Vec::new();
    for mut group in by_name.into_values() {
        let compare = group.len() > 1;
        group.sort_by_key(|(explicit, c)| (!*explicit, c.root.components().count()));
        let mut seen = HashSet::new();
        for (explicit, candidate) in group {
            if compare
                && let Some(origin) = globe_core::git::local_origin(&candidate.root)
                && !seen.insert(origin)
                && !explicit
            {
                other_folders.push(candidate);
            } else {
                projects.push(candidate);
            }
        }
    }
    for folders in [&mut projects, &mut other_folders] {
        folders.sort_by_cached_key(|project| {
            project
                .root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        });
    }
    Discovery {
        projects,
        other_folders,
        errors,
    }
}

fn generated_folder(home: &Path, root: &Path) -> bool {
    if root.ancestors().any(|path| {
        path.ends_with(".claude/worktrees")
            || path.ends_with(".t3/worktrees")
            || path.ends_with(".codex/worktrees")
    }) {
        return true;
    }
    let Ok(relative) = root.strip_prefix(home) else {
        return false;
    };
    if relative.starts_with(".t3/scratch")
        || relative.starts_with("Library/Application Support/Claude/scratch-workspaces")
        || relative.starts_with(".config/Claude/scratch-workspaces")
        || relative.starts_with(".config/claude/scratch-workspaces")
    {
        return true;
    }
    let Ok(codex) = relative.strip_prefix("Documents/Codex") else {
        return false;
    };
    let mut parts = codex.iter();
    parts
        .next()
        .and_then(|date| date.to_str())
        .is_some_and(|date| date.len() == 10 && date.parse::<jiff::civil::Date>().is_ok())
        && parts.next().is_some()
}

fn has_project_markers(root: &Path, has_descendants: bool) -> bool {
    let git = root.join(".git");
    if git.is_file()
        || (git.is_dir()
            && (!has_descendants
                || git.join("logs/HEAD").is_file()
                || git.join("packed-refs").is_file()
                || fs::read_dir(git.join("refs/heads"))
                    .is_ok_and(|mut refs| refs.next().is_some())))
    {
        return true;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        if name == "src" || name.ends_with(".xcodeproj") || name.ends_with(".xcworkspace") {
            return entry.path().is_dir();
        }
        let manifest = matches!(
            name,
            "Cargo.toml"
                | "package.json"
                | "pyproject.toml"
                | "requirements.txt"
                | "go.mod"
                | "pom.xml"
                | "build.gradle"
                | "build.gradle.kts"
                | "settings.gradle"
                | "settings.gradle.kts"
                | "Package.swift"
                | "Makefile"
                | "CMakeLists.txt"
                | "Gemfile"
                | "composer.json"
                | "wally.toml"
        ) || name.ends_with(".project.json")
            || name.ends_with(".csproj")
            || name.ends_with(".sln");
        manifest && entry.path().is_file()
    })
}

type Reader = fn(&Path) -> Result<Vec<PathBuf>, ()>;

fn sqlite(file: &Path, query: &str) -> Result<Vec<u8>, ()> {
    read_sqlite(file, query, "-json")
}

/// A closed WAL database can lack both sidecar files. Opening it read-only
/// then fails on macOS or creates new sidecars on some other SQLite builds.
/// Never use immutable mode when a journal could contain newer transactions.
fn clean_snapshot(file: &Path) -> Option<(u64, u64, u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::symlink_metadata(file).ok()?;
    if !metadata.is_file() {
        return None;
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = file.as_os_str().to_owned();
        sidecar.push(suffix);
        if !matches!(fs::symlink_metadata(sidecar), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return None;
        }
    }
    Some((
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
    ))
}

fn immutable_uri(file: &Path) -> String {
    use std::fmt::Write;
    let mut uri = String::from("file:");
    for &b in file.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(char::from(b));
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    uri.push_str("?immutable=1");
    uri
}

pub(crate) fn read_sqlite(file: &Path, query: &str, mode: &str) -> Result<Vec<u8>, ()> {
    let path = file.canonicalize().map_err(|_| ())?;
    let before = clean_snapshot(&path);
    let source = if before.is_some() {
        std::ffi::OsString::from(immutable_uri(&path))
    } else {
        path.as_os_str().to_owned()
    };
    let mut command = Command::new("/usr/bin/sqlite3");
    command
        .args(["-readonly", mode, "-init", "/dev/null"])
        .arg(source)
        .arg(query)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // The history of every chat in a project can be large.
    let limit = Limit::Complete(1 << 30);
    let timeout = Duration::from_secs(120);
    let result =
        capture(&mut command, timeout, limit, Leftovers::Stop, |_| false).map_err(|_| ())?;
    if before.is_some() && clean_snapshot(&path) != before {
        // A writer opened or replaced it during the read. Do not import a torn view.
        return Err(());
    }
    result.status.success().then_some(result.stdout).ok_or(())
}

fn sqlite_paths(file: &Path, query: &str) -> Result<Vec<PathBuf>, ()> {
    #[derive(Deserialize)]
    struct Row {
        path: PathBuf,
    }

    let output = sqlite(file, query)?;
    // sqlite3 emits no JSON at all for an empty result.
    if output.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Row> = serde_json::from_slice(&output).map_err(|_| ())?;
    Ok(rows.into_iter().map(|row| row.path).collect())
}

pub(crate) fn t3(file: &Path) -> Result<Vec<PathBuf>, ()> {
    sqlite_paths(
        file,
        "SELECT workspace_root AS path FROM projection_projects
         WHERE deleted_at IS NULL AND archived_at IS NULL",
    )
}

#[derive(Deserialize)]
struct Registry {
    #[serde(default)]
    projects: BTreeMap<PathBuf, IgnoredAny>,
}

fn claude(file: &Path) -> Result<Vec<PathBuf>, ()> {
    let data = fs::read(file).map_err(|_| ())?;
    let registry: Registry = serde_json::from_slice(&data).map_err(|_| ())?;
    Ok(registry.projects.into_keys().collect())
}

fn codex_config(file: &Path) -> Result<Vec<PathBuf>, ()> {
    let data = fs::read_to_string(file).map_err(|_| ())?;
    let registry: Registry = toml::from_str(&data).map_err(|_| ())?;
    Ok(registry.projects.into_keys().collect())
}

fn codex(dir: &Path) -> Result<Vec<PathBuf>, ()> {
    let db = dir.join("state_5.sqlite");
    if db.try_exists().map_err(|_| ())? {
        let table = sqlite(
            &db,
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='project_roots'",
        )?;
        if !table.is_empty() {
            return sqlite_paths(&db, "SELECT path FROM project_roots");
        }
    }

    let file = dir.join(".codex-global-state.json");
    if !file.try_exists().map_err(|_| ())? {
        return Ok(Vec::new());
    }
    let data = fs::read(file).map_err(|_| ())?;
    let state: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&data).map_err(|_| ())?;
    let mut paths = Vec::new();
    for (key, value) in &state {
        if key == "local-projects" {
            for project in value.as_object().ok_or(())?.values() {
                if let Some(roots) = project.get("rootPaths") {
                    paths.extend(Vec::<PathBuf>::deserialize(roots).map_err(|_| ())?);
                }
            }
        } else if key == "electron-saved-workspace-roots"
            || key.starts_with("electron-owner-value:electron-saved-workspace-roots:")
        {
            paths.extend(Vec::<PathBuf>::deserialize(value).map_err(|_| ())?);
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::discover_in;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink, path::Path, process::Command};
    use tempfile::tempdir;

    fn visits(home: &Path, folders: &[&str]) {
        let mut registry = json!({"projects": {}});
        for folder in folders {
            let root = home.join(folder);
            fs::create_dir_all(&root).expect("visited folder");
            registry["projects"][root.to_str().expect("path")] = json!({});
        }
        fs::write(home.join(".claude.json"), registry.to_string()).expect("Claude");
    }

    fn database(path: &Path, sql: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("registry folder");
        assert!(
            Command::new("/usr/bin/sqlite3")
                .args(["-init", "/dev/null"])
                .arg(path)
                .arg(sql)
                .status()
                .expect("sqlite3")
                .success()
        );
    }

    #[test]
    fn a_closed_wal_snapshot_needs_no_writable_sidecar() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("a name ? # 100% café.sqlite");
        database(
            &file,
            "PRAGMA journal_mode=WAL; CREATE TABLE smoke(value TEXT); INSERT INTO smoke VALUES ('ready');",
        );
        // A backup of a checkpointed WAL database has just the main file.
        for suffix in ["-wal", "-shm"] {
            let sidecar = dir
                .path()
                .join(format!("a name ? # 100% café.sqlite{suffix}"));
            if sidecar.exists() {
                fs::remove_file(sidecar).unwrap();
            }
        }
        let before = fs::read(&file).unwrap();
        let bytes = super::read_sqlite(&file, "SELECT value FROM smoke", "-list").unwrap();
        assert_eq!(bytes, b"ready\n");
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_live_database_includes_transactions_still_in_the_wal() {
        use std::{io::Read, process::Stdio};

        let dir = tempdir().unwrap();
        let file = dir.path().join("live.sqlite");
        database(
            &file,
            "PRAGMA journal_mode=WAL; CREATE TABLE smoke(value TEXT); INSERT INTO smoke VALUES ('old');",
        );
        let mut writer = Command::new("/usr/bin/sqlite3")
            .args([
                "-batch",
                "-bail",
                "-init",
                "/dev/null",
                "-cmd",
                "UPDATE smoke SET value='new'; SELECT value FROM smoke;",
            ])
            .arg(&file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut committed = [0; 4];
        writer
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut committed)
            .unwrap();
        let bytes = super::read_sqlite(&file, "SELECT value FROM smoke", "-list");
        assert!(writer.wait().unwrap().success());
        assert_eq!(&committed, b"new\n");
        assert_eq!(bytes.unwrap(), committed);
    }

    #[test]
    fn merges_existing_folders_and_ignores_removed_and_unusable_entries() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        let alpha = home.join("alpha.project");
        let beta = home.join("Beta");
        let alias = home.join("alias");
        for path in [&alpha, &beta, &home.join("archived"), &home.join("deleted")] {
            fs::create_dir(path).expect("folder");
        }
        fs::create_dir(beta.join(".git")).expect("repository");
        symlink(&alpha, &alias).expect("alias");
        let dir = home.display();
        database(
            &home.join(".t3/userdata/statev2.sqlite"),
            &format!(
                "CREATE TABLE projection_projects(workspace_root, deleted_at, archived_at);
                 INSERT INTO projection_projects VALUES
                 ('{dir}/alias', NULL, NULL), ('{dir}/archived', NULL, 1), ('{dir}/deleted', 1, NULL);"
            ),
        );
        let file = home.join(".claude.json");
        let claude = json!({"projects": {
            (alpha.to_str().expect("path")): {},
            (home.to_str().expect("path")): {},
            (file.to_str().expect("path")): {},
            (home.join("missing").to_str().expect("path")): {},
            "/": {}, ".": {}
        }});
        fs::write(&file, claude.to_string()).expect("Claude");
        database(
            &home.join(".codex/state_5.sqlite"),
            &format!(
                "CREATE TABLE project_roots(path); INSERT INTO project_roots VALUES ('{dir}/alias');"
            ),
        );
        fs::write(
            home.join(".codex/config.toml"),
            format!(
                "[projects.'{dir}/alpha.project']\ntrust_level = 'trusted'\n[projects.'{dir}/Beta']"
            ),
        )
        .expect("Codex config");

        let result = discover_in(&home);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(result.other_folders.is_empty());
        assert_eq!(result.projects.len(), 2);
        assert_eq!(result.projects[0].root, alpha);
        assert_eq!(
            result.projects[0].sources,
            ["T3 Code", "Claude Code", "Codex"]
        );
        assert_eq!(result.projects[1].root, beta);
        assert_eq!(result.projects[1].sources, ["Codex"]);
    }

    #[test]
    fn distinguishes_explicit_projects_from_visits_even_with_the_same_source_label() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        visits(&home, &["notes", "Alpha", "desktop", "t3"]);
        fs::write(home.join("Alpha/homework.py"), "print(42)").expect("loose script");
        fs::write(home.join("notes/README.md"), "one-off").expect("notes");
        symlink(home.join("notes"), home.join("alias")).expect("alias");
        let dir = home.display();
        database(
            &home.join(".t3/userdata/statev2.sqlite"),
            &format!(
                "CREATE TABLE projection_projects(workspace_root, deleted_at, archived_at);
                 INSERT INTO projection_projects VALUES ('{dir}/t3', NULL, NULL);"
            ),
        );
        database(
            &home.join(".codex/state_5.sqlite"),
            &format!(
                "CREATE TABLE project_roots(path); INSERT INTO project_roots VALUES ('{dir}/desktop');"
            ),
        );
        fs::write(
            home.join(".codex/config.toml"),
            format!("[projects.'{dir}/alias']\n[projects.'{dir}/desktop']"),
        )
        .expect("Codex config");
        let result = discover_in(&home);
        assert!(result.errors.is_empty());
        assert_eq!(result.projects.len(), 2);
        assert_eq!(result.projects[0].root, home.join("desktop"));
        assert_eq!(result.projects[0].sources, ["Claude Code", "Codex"]);
        assert_eq!(result.projects[1].root, home.join("t3"));
        assert_eq!(result.other_folders.len(), 2);
        assert_eq!(result.other_folders[0].root, home.join("Alpha"));
        assert_eq!(result.other_folders[1].root, home.join("notes"));
        assert_eq!(result.other_folders[1].sources, ["Claude Code", "Codex"]);
    }

    #[test]
    fn generated_folders_stay_optional_even_when_registered_as_repositories() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        let generated = [
            ".t3/scratch/a",
            "Library/Application Support/Claude/scratch-workspaces/b",
            ".config/Claude/scratch-workspaces/c",
            "repo/.claude/worktrees/d",
            ".t3/worktrees/e",
            ".codex/worktrees/branch/f",
            "Documents/Codex/2026-12-21/g",
        ]
        .map(|path| home.join(path));
        let project = home.join("Documents/Codex/my-project/h");
        for root in generated.iter().chain([&project]) {
            fs::create_dir_all(root.join(".git")).expect("repository");
        }
        let state = json!({
            "electron-saved-workspace-roots": generated,
            "local-projects": {"app": {"rootPaths": [project]}}
        });
        fs::write(
            home.join(".codex/.codex-global-state.json"),
            state.to_string(),
        )
        .expect("state");
        let result = discover_in(&home);
        assert!(result.errors.is_empty());
        assert_eq!(result.projects.len(), 1);
        assert_eq!(result.projects[0].root, project);
        assert_eq!(
            result
                .other_folders
                .into_iter()
                .map(|p| p.root)
                .collect::<Vec<_>>(),
            generated
        );
    }

    #[test]
    fn a_single_visit_with_project_markers_is_enough() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        let folders = [
            "android", "apple", "game", "linked", "repo", "rust", "source",
        ];
        visits(&home, &folders);
        for dir in ["apple/App.xcodeproj", "repo/.git", "source/src"] {
            fs::create_dir(home.join(dir)).expect("marker");
        }
        for file in [
            "android/build.gradle.kts",
            "game/default.project.json",
            "linked/.git",
            "rust/Cargo.toml",
        ] {
            fs::write(home.join(file), "").expect("marker");
        }
        let result = discover_in(&home);
        assert!(result.errors.is_empty());
        assert!(result.other_folders.is_empty());
        assert_eq!(
            result
                .projects
                .into_iter()
                .map(|p| p.root)
                .collect::<Vec<_>>(),
            folders.map(|path| home.join(path))
        );
    }

    #[test]
    fn same_name_requires_a_matching_origin_before_an_extra_clone_is_set_aside() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        let folders = ["one/app", "two/deeper/app", "three/app", "four/app"];
        visits(&home, &folders);
        for (path, url) in folders.iter().zip([
            "https://example.org/app",
            "https://example.org/app",
            "https://example.org/other",
            "",
        ]) {
            let root = home.join(path);
            let git = |args: &[&str]| {
                assert!(
                    Command::new("/usr/bin/git")
                        .current_dir(&root)
                        .args(args)
                        .status()
                        .expect("git")
                        .success()
                )
            };
            git(&["init", "-q"]);
            if !url.is_empty() {
                git(&["config", "--local", "remote.origin.url", url]);
            }
        }
        let result = discover_in(&home);
        assert_eq!(result.projects.len(), 3);
        assert_eq!(result.other_folders.len(), 1);
        assert_eq!(result.other_folders[0].root, home.join("two/deeper/app"));
        fs::create_dir(home.join(".codex")).expect("codex");
        fs::write(
            home.join(".codex/.codex-global-state.json"),
            json!({"electron-saved-workspace-roots": [home.join("two/deeper/app")]}).to_string(),
        )
        .expect("desktop");
        let result = discover_in(&home);
        assert_eq!(result.other_folders[0].root, home.join("one/app"));
    }

    #[test]
    fn empty_git_parent_is_optional_but_nested_projects_keep_their_own_markers() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        visits(
            &home,
            &[
                "collection",
                "collection/sub/app",
                "collection/sub/app/module",
            ],
        );
        for folder in ["collection", "collection/sub/app"] {
            let git = home.join(folder).join(".git");
            fs::create_dir_all(git.join("refs/heads")).expect("repository");
            fs::write(git.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        }
        fs::write(
            home.join("collection/sub/app/.git/refs/heads/main"),
            "a".repeat(40),
        )
        .expect("commit");
        fs::write(home.join("collection/sub/app/module/package.json"), "{}").expect("manifest");
        let result = discover_in(&home);
        assert!(result.errors.is_empty());
        assert_eq!(result.other_folders.len(), 1);
        assert_eq!(result.other_folders[0].root, home.join("collection"));
        assert_eq!(result.projects.len(), 2);
        assert_eq!(result.projects[0].root, home.join("collection/sub/app"));
        assert_eq!(
            result.projects[1].root,
            home.join("collection/sub/app/module")
        );
    }

    #[test]
    fn legacy_roots_are_used_only_without_a_project_table() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        let db = home.join(".codex/state_5.sqlite");
        database(&db, "CREATE TABLE other(id);");
        let a = home.join("a");
        let b = home.join("b");
        let c = home.join("c");
        fs::create_dir(&a).expect("project");
        fs::create_dir(&b).expect("project");
        fs::create_dir(&c).expect("project");
        let state = json!({
            "local-projects": {"key": {"rootPaths": [a]}},
            "electron-saved-workspace-roots": [b],
            "electron-owner-value:electron-saved-workspace-roots:owner": [c]
        });
        fs::write(
            home.join(".codex/.codex-global-state.json"),
            state.to_string(),
        )
        .expect("state");
        let legacy = discover_in(&home);
        assert!(legacy.errors.is_empty());
        assert_eq!(
            legacy.projects.iter().map(|p| &p.root).collect::<Vec<_>>(),
            [&a, &b, &c]
        );

        database(&db, "CREATE TABLE project_roots(path);");
        let current = discover_in(&home);
        assert!(current.errors.is_empty());
        assert!(current.projects.is_empty());

        database(
            &db,
            &format!("INSERT INTO project_roots VALUES ('{}');", b.display()),
        );
        let modern = discover_in(&home);
        assert!(modern.errors.is_empty());
        assert_eq!(modern.projects.len(), 1);
        assert_eq!(modern.projects[0].root, b);
        assert_eq!(modern.projects[0].sources, ["Codex"]);
    }

    #[test]
    fn missing_sources_are_optional_and_failed_sources_keep_other_results() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        assert!(discover_in(&home).errors.is_empty());
        let db = home.join(".codex/state_5.sqlite");
        database(&db, "CREATE TABLE project_roots(path);");
        fs::write(&db, "not a database").expect("corrupt database");
        fs::write(home.join(".claude.json"), "{").expect("bad JSON");
        let project = home.join("app");
        fs::create_dir(&project).expect("project");
        fs::write(project.join("Cargo.toml"), "").expect("manifest");
        fs::write(
            home.join(".codex/config.toml"),
            format!("[projects.'{}']", project.display()),
        )
        .expect("config");
        let result = discover_in(&home);
        assert_eq!(result.errors, ["Claude Code", "Codex"]);
        assert_eq!(result.projects.len(), 1);
        assert_eq!(result.projects[0].root, project);
        assert_eq!(result.projects[0].sources, ["Codex"]);
    }

    #[test]
    #[ignore = "requires local project lists from all three apps"]
    fn installed_project_lists() {
        let result = super::discover();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        for name in ["T3 Code", "Claude Code", "Codex"] {
            let count = result
                .projects
                .iter()
                .filter(|p| p.sources.contains(&name))
                .count();
            println!("{name} {count}");
            assert!(count > 0);
        }
        println!("Unique folders {}", result.projects.len());
    }
}
