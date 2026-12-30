use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{CreateKind, ModifyKind, RemoveKind},
};
use std::path::{Path, PathBuf};

fn changed(root: &Path, event: &Event) -> bool {
    if event.need_rescan() {
        return true;
    }
    if event.kind.is_access() {
        return false;
    }
    let folder = matches!(
        event.kind,
        EventKind::Create(CreateKind::Folder | CreateKind::Any)
            | EventKind::Remove(RemoveKind::Folder | RemoveKind::Any)
            | EventKind::Modify(ModifyKind::Name(_))
            | EventKind::Any
    );
    event.paths.iter().any(|path| {
        let Ok(path) = path.strip_prefix(root) else {
            return false;
        };
        if path == Path::new("t3.json") {
            return true;
        }
        let Some(parent) = path.parent() else {
            return folder;
        };
        if parent
            .iter()
            .any(|name| name == ".git" || name == "node_modules")
        {
            return false;
        }
        let depth = path.iter().count();
        if path.file_name().is_some_and(|name| name == ".git") {
            return depth <= 3;
        }
        folder && depth <= 2 && !path.starts_with("node_modules")
    })
}

// FSEvents can watch the root once. Limit inotify to shallow directories
// already seen during discovery. Dropping the panel cancels this wait.
pub(super) async fn wait(root: PathBuf, folders: Vec<PathBuf>) -> bool {
    let (signal, receive) = async_channel::bounded(1);
    let base = root.clone();
    let hear = move |event: notify::Result<Event>| {
        if event.is_ok_and(|e| changed(&base, &e)) {
            let _ = signal.try_send(());
        }
    };
    let config = Config::default().with_follow_symlinks(false);
    let Ok(mut watcher) = RecommendedWatcher::new(hear, config) else {
        return false;
    };
    let mode = if cfg!(target_os = "macos") {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    if watcher.watch(&root, mode).is_err() {
        return false;
    }
    for dir in folders {
        if dir.canonicalize().is_ok_and(|p| p == dir) {
            let _ = watcher.watch(&dir, RecursiveMode::NonRecursive);
        }
    }
    receive.recv().await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, ModifyKind, RemoveKind};

    #[test]
    fn repository_events_stop_at_discovery_depth_and_ignore_git_writes() {
        let root = Path::new("/project");
        let folder = EventKind::Create(CreateKind::Folder);
        let gone = EventKind::Remove(RemoveKind::Folder);
        let write = EventKind::Modify(ModifyKind::Data(DataChange::Content));
        let relevant = |kind, file| changed(root, &Event::new(kind).add_path(root.join(file)));
        assert!(relevant(folder, "api"));
        assert!(relevant(gone, "packages/web"));
        assert!(relevant(folder, "packages/web/.git"));
        assert!(relevant(write, "t3.json"));
        assert!(!relevant(folder, "one/two/three"));
        assert!(!relevant(folder, "node_modules/lib"));
        assert!(!relevant(folder, ".git/objects"));
        assert!(!relevant(write, "api/.git/index"));
        assert!(!relevant(write, "api/t3.json"));
        assert!(!relevant(write, "file.txt"));
    }
}
