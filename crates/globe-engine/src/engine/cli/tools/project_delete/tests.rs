use super::super::project_create::tests::live_caller;
use super::*;
use crate::{
    archive::Worker,
    engine::{ListChange, space_id},
    history::{Record, Visibility},
};
use serde_json::json;
use std::{fs, thread};

fn project(root: &Path, title: &str) -> Space {
    Space {
        root: root.to_owned(),
        name: title.to_owned(),
        symbol: title[..1].to_owned(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    }
}

#[test]
fn deletion_requires_exact_review_and_removes_archived_history_only_after_commit() -> io::Result<()>
{
    for linked in [false, true] {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let data = base.join("data");
        let source = project(&base.join("source"), "Caller");
        let target = project(&base.join("target"), "Reviewed");
        fs::create_dir(&source.root)?;
        fs::create_dir(&target.root)?;
        let kept = target.root.join("keep");
        fs::write(&kept, b"original")?;
        let worker = Worker::start(data.clone());
        let archive = worker.archive.clone();
        let host = Engine::start(Some(worker), Some(archive.clone()), None);
        let (window, serving) = if linked {
            let (near, far) = UnixStream::pair()?;
            let owner = host.clone();
            let serving = thread::spawn(move || owner.serve(far, "test"));
            let window = Engine::linked(None);
            window.connect(near, "test").unwrap();
            (window, Some(serving))
        } else {
            (host.clone(), None)
        };
        let file = data.join("spaces.json");
        let original = vec![source.clone(), target.clone()];
        let before = serde_json::to_vec(&json!({"projects":original}))?;
        window
            .prepare_spaces_save()
            .commit(before.clone(), original.clone(), None)?;
        for space in &original {
            host.loaded(&space.root);
        }
        let parent = live_caller(&host, &source.root);
        let mut record = Record::new(target.root.clone());
        record.visibility = Visibility::Archived;
        record.title = "Remember".into();
        archive
            .save(&record, vec![])
            .recv_blocking()
            .unwrap()
            .unwrap();
        let stale = record.clone();
        let child = host.adopt(record, Default::default());
        let prepare = |target: &Space, force: bool| {
            serde_json::from_value::<ProjectDelete>(json!({"projectId":target.id(),"force":force}))
                .unwrap()
                .prepare(&parent)
        };
        assert!(prepare(&source, true).is_err());
        assert!(prepare(&target, false).is_err());
        let request = prepare(&target, true).unwrap();
        assert_eq!(request.count, 1);
        let save = |request: &Deletion, spaces: Vec<Space>| {
            let bytes = serde_json::to_vec(&json!({"projects":spaces}))?;
            window
                .prepare_spaces_save()
                .commit_deletion(bytes, spaces, request)
        };
        let abandoned = request.test_peer(&host)?;
        drop(abandoned);
        assert!(save(&request, vec![source.clone()]).is_err());
        let _peer = request.test_peer(&host)?;
        assert!(save(&request, original.clone()).is_err());
        assert!(save(&request, vec![]).is_err());
        use super::super::super::InteractionMode;
        parent.desk_with(|t| t.record_mut().interaction = InteractionMode::Plan);
        assert!(save(&request, vec![source.clone()]).is_err());
        parent.desk_with(|t| t.record_mut().interaction = InteractionMode::Default);
        let moved = base.join("moved");
        fs::rename(&target.root, &moved)?;
        fs::create_dir(&target.root)?;
        assert!(save(&request, vec![source.clone()]).is_err());
        fs::remove_dir(&target.root)?;
        fs::rename(&moved, &target.root)?;
        let joining = host.0.profile_saves.joining();
        assert!(save(&request, vec![source.clone()]).is_err());
        drop(joining);
        let other = host.adopt(Record::new(target.root.clone()), Default::default());
        assert!(save(&request, vec![source.clone()]).is_err());
        assert_eq!(fs::read(&file)?, before);
        assert_eq!(host.spaces(), original);
        assert!(host.thread(child.id()).is_some());
        let request = prepare(&target, true).unwrap();
        let _peer = request.test_peer(&host)?;
        let changes = host.watch_threads().changes;
        let old = window.prepare_spaces_save();
        save(&request, vec![source.clone()])?;
        assert!(old.commit(before, original, None).is_err());
        assert!(
            std::iter::from_fn(|| changes.try_recv().ok())
                .any(|e| e == ListChange::SpaceRemoved(space_id(&target.root)))
        );
        assert!(host.thread(child.id()).is_none());
        assert!(host.thread(other.id()).is_none());
        let ghost = host.adopt(stale, Default::default());
        assert!(ghost.read_open(|_| ()).is_none());
        assert!(host.thread(child.id()).is_none());
        assert_eq!(window.spaces(), std::slice::from_ref(&source));
        assert_eq!(host.spaces(), [source]);
        assert_eq!(fs::read(&kept)?, b"original");
        if let Some(serving) = serving {
            window.shutdown();
            serving.join().unwrap().unwrap();
        }
        host.shutdown();
        let mut reopened = Worker::start(data);
        assert!(
            reopened
                .archive
                .load(target.root, None)
                .recv_blocking()
                .unwrap()
                .unwrap()
                .records
                .is_empty()
        );
        reopened.finish();
    }
    Ok(())
}
