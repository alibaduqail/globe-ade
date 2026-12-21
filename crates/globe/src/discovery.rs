use serde::{Deserialize, de::IgnoredAny};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) struct Discovery {
    pub projects: Vec<Candidate>,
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
            errors: vec!["T3 Code", "Claude Code", "Codex"],
        },
    }
}

fn discover_in(home: &Path) -> Discovery {
    let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    let mut roots = BTreeMap::<PathBuf, Vec<&'static str>>::new();
    let mut errors = Vec::new();
    for (name, file, read) in [
        ("T3 Code", ".t3/userdata/statev2.sqlite", t3 as Reader),
        ("Claude Code", ".claude.json", claude),
        ("Codex", ".codex", codex),
        ("Codex", ".codex/config.toml", codex_config),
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
            let sources = roots.entry(root).or_default();
            if !sources.contains(&name) {
                sources.push(name);
            }
        }
    }
    let mut projects: Vec<_> = roots
        .into_iter()
        .map(|(root, sources)| Candidate { root, sources })
        .collect();
    projects.sort_by_cached_key(|project| {
        project
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    });
    Discovery { projects, errors }
}

type Reader = fn(&Path) -> Result<Vec<PathBuf>, ()>;

fn sqlite(file: &Path, query: &str) -> Result<Vec<u8>, ()> {
    read_sqlite(file, query, "-json")
}

pub(crate) fn read_sqlite(file: &Path, query: &str, mode: &str) -> Result<Vec<u8>, ()> {
    let result = Command::new("/usr/bin/sqlite3")
        .args(["-readonly", mode, "-init", "/dev/null"])
        .arg(file)
        .arg(query)
        .output()
        .map_err(|_| ())?;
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

fn t3(file: &Path) -> Result<Vec<PathBuf>, ()> {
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
    fn merges_existing_folders_and_ignores_removed_and_unusable_entries() {
        let temp = tempdir().expect("home");
        let home = temp.path().canonicalize().expect("home");
        let alpha = home.join("alpha.project");
        let beta = home.join("Beta");
        let alias = home.join("alias");
        for path in [&alpha, &beta, &home.join("archived"), &home.join("deleted")] {
            fs::create_dir(path).expect("folder");
        }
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
