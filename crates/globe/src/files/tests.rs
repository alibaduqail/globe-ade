use super::{Listing, Touch, count, fair, look, mention, preview, walk::walk};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

fn write(root: &Path, files: &[&str]) {
    for file in files {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), "").unwrap();
    }
}

fn git(root: &Path, args: &[&str]) {
    let mut git = Command::new("/usr/bin/git");
    git.args(["-c", "user.name=a", "-c", "user.email=a@example.com"]);
    git.args(["-c", "protocol.file.allow=always"]);
    let output = git.args(args).current_dir(root).output().unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
}

fn list(root: &Path) -> Vec<String> {
    names(&Listing::of(root).unwrap())
}

fn names(listing: &Listing) -> Vec<String> {
    let paths = listing.paths.iter();
    paths.map(|path| path.display().to_string()).collect()
}

fn paths(names: &[&str]) -> Option<BTreeSet<PathBuf>> {
    Some(names.iter().map(PathBuf::from).collect())
}

#[test]
fn hidden_and_redirected_files_stay_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    write(&root, &["src/my file", "deps", ".env"]);
    fs::write(root.join(".gitignore"), "deps\n").unwrap();
    symlink("src/my file", root.join("redirect")).unwrap();
    assert_eq!(list(&root), ["redirect", "src/my file"]);
    assert_eq!(mention(Path::new("src/my file")), r#"@"src/my file""#);
    let open = |path: &str| preview::start(&root, Path::new(path));
    assert!(open("src/my file").is_ok());
    assert!(open("redirect").is_err());
    fs::rename(root.join("src"), tmp.path().join("moved")).unwrap();
    symlink(tmp.path().join("moved"), root.join("src")).unwrap();
    for path in ["src/my file", "../moved/my file", "/etc/hosts", "src"] {
        assert!(open(path).is_err(), "{path}");
        let shown = preview::preview(&root, Path::new(path));
        let nothing = |p: preview::Preview| matches!(p.content, preview::Content::Nothing(_));
        assert!(shown.map_or(true, nothing), "{path}");
    }
}

#[test]
fn an_unreadable_folder_leaves_the_other_files_listed() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), &["main.rs"]);
    let locked = tmp.path().join("database");
    fs::create_dir(&locked).unwrap();
    let unlocked = fs::metadata(&locked).unwrap().permissions();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let files = Listing::of(tmp.path());
    fs::set_permissions(&locked, unlocked).unwrap();
    assert_eq!(names(&files.unwrap()), ["main.rs"]);
}

#[test]
fn git_says_what_is_in_a_repository() {
    let home = tempfile::tempdir().unwrap();
    // Rules above a repository don't count.
    fs::write(home.path().join(".gitignore"), "*\n").unwrap();
    let lib = home.path().join("lib");
    write(&lib, &["lib.c"]);
    git(&lib, &["init", "-q"]);
    git(&lib, &["add", "-A"]);
    git(&lib, &["commit", "-qm", "lib"]);
    let root = home.path().join("repo");
    write(
        &root,
        &[
            "main.rs",
            "gone.rs",
            ".github/ci.yml",
            ".env.example",
            "out/kept.txt",
        ],
    );
    fs::write(root.join(".gitignore"), "build\n").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(
        &root,
        &[
            "submodule",
            "--quiet",
            "add",
            lib.to_str().unwrap(),
            "vendor/lib",
        ],
    );
    fs::remove_file(root.join("gone.rs")).unwrap();
    write(
        &root,
        &[
            "new/file.rs",
            "build",
            ".env",
            ".env.local",
            "env/pyvenv.cfg",
            "env/lib/a.py",
            "node_modules/x/index.js",
        ],
    );
    symlink("new", root.join("shortcut")).unwrap();
    let listing = Listing::of(&root).unwrap();
    assert_eq!(
        names(&listing),
        [
            ".env.example",
            ".github/ci.yml",
            ".gitignore",
            ".gitmodules",
            "main.rs",
            "new/file.rs",
            "out/kept.txt",
            "shortcut",
            "vendor/lib/lib.c"
        ]
    );
    assert_eq!(listing.links[Path::new("shortcut")], Path::new("new"));
    for quiet in [
        "build",
        "env/lib/b.py",
        "node_modules/y/z.js",
        ".env",
        ".git/index",
        ".DS_Store",
    ] {
        assert_eq!(listing.touches(Path::new(quiet)), Touch::Nothing, "{quiet}");
    }
}

#[test]
fn environments_and_output_are_known_by_what_is_in_them() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        &[
            "env/pyvenv.cfg",
            "env/lib/a.py",
            "tools/conda-meta/history",
            "tools/bin/python",
            "cache/CACHEDIR.TAG",
            "cache/x",
            "node_modules/a/index.js",
            "app/Cargo.toml",
            "app/target/debug/app",
            "target/chapter.md",
            "scripts/train.py",
            "figures/churn.png",
        ],
    );
    let listing = Listing::of(root).unwrap();
    // A folder that a writer named `target` is not the output of a build.
    assert_eq!(
        names(&listing),
        [
            "app/Cargo.toml",
            "figures/churn.png",
            "scripts/train.py",
            "target/chapter.md"
        ]
    );
    assert_eq!(listing.touches(Path::new("env/lib/b.py")), Touch::Nothing);
}

#[test]
fn a_limit_never_hides_the_end_of_the_alphabet() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for top in ["apps", "packages", "zebra"] {
        for n in 0..40 {
            write(root, &[&format!("{top}/module-{n}/src/file.ts")]);
        }
    }
    write(root, &["package.json", "tsconfig.json"]);
    let whole = Listing::of(root).unwrap();
    assert_eq!((whole.paths.len(), whole.limit()), (122, None));
    let cut = [
        walk(root, &[PathBuf::new()], 60).unwrap().paths,
        fair(whole.paths, 60),
    ];
    for paths in cut {
        assert!(paths.len() <= 60);
        for kept in ["package.json", "tsconfig.json", "apps", "packages", "zebra"] {
            assert!(paths.iter().any(|path| path.starts_with(kept)), "{kept}");
        }
    }
    let limited = walk(root, &[PathBuf::new()], 60).unwrap();
    assert!(limited.limit().unwrap().contains("Some are not listed"));
    assert_eq!(
        [7, 999, 40_012, 1_000_000].map(count),
        ["7", "999", "40,012", "1,000,000"]
    );
}

#[test]
fn deleting_a_listed_file_makes_room_for_one_beyond_the_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, &["a", "b", "c"]);
    let limited = Arc::new(Listing::of(root).unwrap().finish(2));
    assert_eq!(names(&limited), ["a", "b"]);
    assert!(limited.limit().is_some());

    fs::write(root.join("a"), "updated").unwrap();
    let edit = look(root, Some(&limited), paths(&["a"])).unwrap();
    assert_eq!(edit.edited, Some(vec![PathBuf::from("a")]));

    fs::remove_file(root.join("a")).unwrap();
    let next = look(root, Some(&edit.listing), paths(&["a"])).unwrap();
    assert_eq!(names(&next.listing), ["b", "c"]);
    assert_eq!(next.listing.limit(), None);
}

/// Every step is made on disk and told by name. The result has to be the list
/// that a fresh look gives.
fn follows_changes(root: &Path) {
    let mut listing = Arc::new(Listing::of(root).unwrap());
    let mut step = |told: &[&str], edited: &[&str], change: &dyn Fn()| {
        change();
        let next = look(root, Some(&listing), paths(told)).unwrap();
        assert_eq!(names(&next.listing), list(root), "{told:?}");
        let found = next.edited.map(|paths| {
            paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        });
        assert_eq!(found.unwrap_or_default(), edited, "{told:?}");
        listing = next.listing;
    };
    step(&["src/a.rs"], &["src/a.rs"], &|| {
        fs::write(root.join("src/a.rs"), "x").unwrap()
    });
    step(&["src/new/b.rs", "src/new"], &["src/new/b.rs"], &|| {
        write(root, &["src/new/b.rs"])
    });
    step(&["src/a.rs.tmp"], &[], &|| {});
    step(&["src/new", "lib"], &["lib/b.rs"], &|| {
        fs::rename(root.join("src/new"), root.join("lib")).unwrap();
    });
    step(&["src/a.rs"], &[], &|| {
        fs::remove_file(root.join("src/a.rs")).unwrap()
    });
    step(&["src/c.rs"], &["src/c.rs"], &|| write(root, &["src/c.rs"]));
    step(&["dist/assets/x.js"], &[], &|| {
        write(root, &["dist/assets/x.js"])
    });
    step(&["link"], &["link"], &|| {
        symlink("src", root.join("link")).unwrap()
    });
    step(&["src/c.rs", "src/c.rs/d.rs"], &["src/c.rs/d.rs"], &|| {
        fs::remove_file(root.join("src/c.rs")).unwrap();
        write(root, &["src/c.rs/d.rs"]);
    });
    step(&[".gitignore"], &[], &|| {
        fs::write(root.join(".gitignore"), "lib/\n").unwrap()
    });
    step(&["dist/assets/x.js"], &["dist/assets/x.js"], &|| {});
}

#[test]
fn a_change_gives_the_same_list_as_a_fresh_look() {
    for repository in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, &["src/a.rs", "src/z.rs", "top"]);
        fs::write(root.join(".gitignore"), "dist/\n").unwrap();
        if repository {
            git(root, &["init", "-q"]);
            git(root, &["add", "-A"]);
        }
        follows_changes(root);
    }
}

#[test]
fn files_of_another_branch_are_found_after_a_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, &["a"]);
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "a"]);
    git(root, &["switch", "-qc", "other"]);
    write(root, &["deep/b"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "b"]);
    git(root, &["switch", "-q", "-"]);
    let old = Arc::new(Listing::of(root).unwrap());
    assert_eq!(names(&old), ["a"]);
    git(root, &["switch", "-q", "other"]);
    let next = look(root, Some(&old), paths(&["deep"])).unwrap();
    assert_eq!(names(&next.listing), ["a", "deep/b"]);
}

fn shown(root: &Path, name: &str) -> (String, String) {
    let preview = preview::preview(root, Path::new(name)).unwrap();
    match preview.content {
        preview::Content::Text(text) => (text, preview.note),
        _ => panic!("no text"),
    }
}

#[test]
fn a_preview_says_what_it_leaves_out() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("short"), "one\ntwo\n").unwrap();
    assert_eq!(
        shown(root, "short"),
        ("one\ntwo\n".into(), "2 lines  ·  8 bytes".into())
    );
    // One endless line is slow to lay out, so it stays short, and a letter stays whole.
    fs::write(root.join("packed.js"), "a".repeat(128 * 1024 - 1) + "本本").unwrap();
    let (text, note) = shown(root, "packed.js");
    assert!(
        text.ends_with('a') && note == "Only the first 1 line of 131 KB",
        "{note}"
    );
    fs::write(root.join("old.csv"), b"M\xfcller\n").unwrap();
    let (text, note) = shown(root, "old.csv");
    assert_eq!(text, "Müller\n");
    assert!(note.ends_with("read as Latin-1"));
}
