use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

#[test]
fn visuals_belong_to_one_thread_and_survive_without_the_source_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("chart.html");
    let html = "<html><body>Quarterly revenue</body></html>";
    fs::write(&file, html).unwrap();
    let from_disk = document(None, Some(file.clone()), Some(&root)).unwrap();
    let one = root.join("one");
    let two = root.join("two");
    let saved = save(&one, "Revenue", &from_disk).unwrap();
    fs::remove_file(file).unwrap();
    let metadata = list(&one).unwrap();
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0].id, saved.id);
    assert_eq!(metadata[0].title, "Revenue");
    assert!(metadata[0].html.is_none());
    let path = one.join(&saved.id);
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    assert!(list(&two).unwrap().is_empty());
    assert!(run(&two, Action::Read(saved.id.clone())).is_err());
    assert!(run(&two, Action::Delete(format!("../one/{}", saved.id))).is_err());
    assert_eq!(
        run(&one, Action::Read(saved.id.clone())).unwrap()[0]
            .html
            .as_deref(),
        Some(html)
    );
    assert!(run(&one, Action::Delete(saved.id)).unwrap().is_empty());
    assert!(!path.exists());
}

#[test]
fn the_caller_cannot_borrow_access_to_a_file_outside_its_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    fs::create_dir(&root).unwrap();
    let file = base.join("private.html");
    fs::write(&file, "private").unwrap();
    let link = root.join("innocent.html");
    symlink(&file, &link).unwrap();
    for bad in [file, link, root.join("../private.html")] {
        assert!(document(None, Some(bad), Some(&root)).is_err());
    }
    let inside = root.join("chart.html");
    fs::write(&inside, "<h1>Chart</h1>").unwrap();
    assert!(document(None, Some(inside.clone()), None).is_err());
    assert!(document(Some("x".into()), Some(inside), Some(&root)).is_err());
    assert!(document(Some("   ".into()), None, None).is_err());
    assert!(document(Some("a".repeat(MAX_DOCUMENT + 1)), None, None).is_err());
    assert!(document(Some("<h1>Chart</h1>".into()), None, None).is_ok());
}

#[test]
fn listing_skips_unrelated_files_but_never_reads_a_link_or_paths_as_attachments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join(".temp"), "in progress").unwrap();
    let item = save(&root, "Preview", "<div>data</div>").unwrap();
    let id = Uuid::new_v4().to_string();
    symlink(root.join(&item.id), root.join(&id)).unwrap();
    assert!(run(&root, Action::Read(id)).is_err());
    assert!(
        run(
            &root,
            Action::Read(root.join(item.id).to_string_lossy().into())
        )
        .is_err()
    );
    assert_eq!(list(&root).unwrap().len(), 1);
    assert!(save(&root, "invalid\ntitle", "x").is_err());
}
