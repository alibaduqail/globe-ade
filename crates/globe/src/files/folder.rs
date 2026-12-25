//! A project folder that several views look at. It is listed when a view first
//! draws it and kept up to date only while one still does.
use super::{Listing, Touch, look};
use gpui::{prelude::*, *};
use notify::{RecursiveMode, Watcher};
use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// A tool often writes several files in a row, so wait until it pauses.
const QUIET: Duration = Duration::from_millis(250);
/// Something that never pauses still shows up after this many waits.
const PATIENCE: usize = 8;
/// Looking may take one part in five of the time.
const REST: u32 = 4;
/// How long a list that no view needs stays easy to bring up to date. Until
/// then Globe only notes the names that change, and looks at nothing.
const LINGER: Duration = Duration::from_secs(5 * 60);
/// How often to look where the system can't say what changes.
const POLL: Duration = Duration::from_secs(5);
/// Beyond this many names, look at everything.
const MAX_CHANGES: usize = 500;

pub(crate) struct Folder {
    root: PathBuf,
    /// The last list. While `complete` is false, new files may be missing.
    pub listing: Option<Arc<Listing>>,
    pub error: Option<String>,
    complete: bool,
    needs: Rc<Cell<usize>>,
    changes: Changes,
    task: Option<Task<()>>,
    /// How often it looked at the disk.
    #[cfg(test)]
    pub looks: usize,
}

/// Files that are new or may have new contents. Nothing if any file may.
pub(crate) struct Edited(pub Option<Vec<PathBuf>>);
impl EventEmitter<Edited> for Folder {}

/// The folders that were needed a moment ago.
#[derive(Default)]
struct Recent(HashMap<PathBuf, Entity<Folder>>);
impl Global for Recent {}

/// Keeps a folder up to date until it is dropped.
pub(crate) struct Need {
    needs: Rc<Cell<usize>>,
    changes: Changes,
}

/// Keeps telling a view about a folder.
pub(crate) struct Follow {
    _need: Need,
    _heard: Subscription,
}

impl Drop for Need {
    fn drop(&mut self) {
        self.needs.set(self.needs.get() - 1);
        self.changes.wake();
    }
}

impl Folder {
    /// The one folder at `root`, shared by everything that shows it.
    pub fn at(root: &Path, cx: &mut App) -> Entity<Self> {
        if let Some(folder) = cx.default_global::<Recent>().0.get(root) {
            return folder.clone();
        }
        let folder = cx.new(|_| Self {
            root: root.to_owned(),
            listing: None,
            error: None,
            complete: false,
            needs: Rc::default(),
            changes: Changes::new(),
            task: None,
            #[cfg(test)]
            looks: 0,
        });
        let recent = cx.default_global::<Recent>();
        recent.0.insert(root.to_owned(), folder.clone());
        folder
    }

    /// Lists the folder now if it isn't, and follows it as long as the result lives.
    pub fn need(&mut self, cx: &mut Context<Self>) -> Need {
        self.needs.set(self.needs.get() + 1);
        if self.task.is_none() {
            self.changes.anything();
            self.task = Some(self.follow(cx));
        }
        self.changes.wake();
        Need {
            needs: self.needs.clone(),
            changes: self.changes.clone(),
        }
    }

    /// Calls `listed` with the list as it is now and with each new one, for as long as the
    /// result lives.
    pub fn each<T: 'static>(
        root: &Path,
        cx: &mut Context<T>,
        listed: impl Fn(&mut T, Result<Arc<Listing>, String>, &mut Context<T>) + 'static,
    ) -> Follow {
        let folder = Self::at(root, cx);
        let need = folder.update(cx, |folder, cx| folder.need(cx));
        let last = Cell::new(None);
        let tell = move |view: &mut T, folder: &Entity<Self>, cx: &mut Context<T>| {
            let folder = folder.read(cx);
            let list = folder.listing.clone();
            let error = folder.error.clone();
            let same = match (last.take(), &list) {
                (Some(last), Some(list)) => Arc::<Listing>::ptr_eq(&last, list) || last == *list,
                _ => false,
            };
            last.set(list.clone());
            match (list, error) {
                (Some(list), _) if !same => listed(view, Ok(list), cx),
                (None, Some(error)) => listed(view, Err(error), cx),
                _ => {}
            }
        };
        let now = folder.clone();
        let tell = Rc::new(tell);
        let first = tell.clone();
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |view, cx| first(view, &now, cx));
        });
        Follow {
            _need: need,
            _heard: cx.observe(&folder, move |view, folder, cx| tell(view, &folder, cx)),
        }
    }

    /// Looks at everything again.
    pub fn look_again(&mut self) {
        self.changes.anything();
        self.changes.wake();
    }

    /// Whether the list has everything that Globe knows of.
    pub fn is_current(&self) -> bool {
        self.complete && self.task.is_some() && !self.changes.lock().waiting()
    }

    /// Shows the same files as a part of a larger folder.
    #[cfg(test)]
    pub fn cut(&mut self, cx: &mut Context<Self>) {
        let paths = self.listing.as_ref().unwrap().paths.clone();
        let limited = Listing {
            paths,
            limited: true,
            ..Listing::default()
        };
        self.listing = Some(Arc::new(limited));
        cx.notify();
    }

    #[cfg(test)]
    pub fn touch(&self, path: &str) {
        self.changes.add([Path::new(path)]);
    }

    fn follow(&self, cx: &mut Context<Self>) -> Task<()> {
        let root = self.root.clone();
        let changes = self.changes.clone();
        let needs = self.needs.clone();
        let test = cx.background_executor().is_test();
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            // Watch before the first look, so that no change falls in between.
            let mut watch = None;
            if !test {
                let (root, changes) = (root.clone(), changes.clone());
                let start = async move { Watch::start(&root, changes).ok() };
                watch = executor.spawn(start).await;
            }
            let mut started = false;
            let mut left = None;
            loop {
                let needed = needs.get() > 0;
                if needed && changes.lock().waiting() {
                    left = None;
                    if std::mem::replace(&mut started, true) {
                        changes.settle(&executor).await;
                    } else {
                        let first = this.update(cx, |folder, cx| folder.first_look(cx));
                        if let Ok(first) = first {
                            first.await;
                        }
                    }
                    let paths = changes.take();
                    let Ok(old) = this.read_with(cx, |folder, _| folder.listing.clone()) else {
                        break;
                    };
                    let (root, changes, watching) = (root.clone(), changes.clone(), watch.take());
                    let work = async move {
                        let start = Instant::now();
                        let mut watching = watching;
                        // Follow a new folder first, so that nothing in it goes unheard.
                        for path in paths.iter().flatten() {
                            if let Some(old) = &old
                                && let Touch::Below(new) = old.touches(path)
                            {
                                cover(&mut watching, &new, old);
                            }
                        }
                        let look = look(&root, old.as_ref(), paths);
                        if let Ok(look) = &look {
                            changes.lock().listing = Some(look.listing.clone());
                            if look.edited.is_none() {
                                cover(&mut watching, Path::new(""), &look.listing);
                            }
                        }
                        (look, watching, start.elapsed())
                    };
                    let (look, watching, took) = executor.spawn(work).await;
                    watch = watching;
                    if this.update(cx, |folder, cx| folder.show(look, cx)).is_err() {
                        break;
                    }
                    executor.timer(took * REST).await;
                } else if !needed {
                    let now = executor.now();
                    let since = now.saturating_duration_since(*left.get_or_insert(now));
                    let Some(wait) = LINGER.checked_sub(since).filter(|wait| !wait.is_zero())
                    else {
                        break;
                    };
                    _ = changes.woken().with_timeout(wait, &executor).await;
                } else if watch.is_some() || test {
                    changes.woken().await;
                } else if changes.woken().with_timeout(POLL, &executor).await.is_err() {
                    changes.anything();
                }
            }
            // Ending a watch waits for its thread.
            executor.spawn(async move { drop(watch) }).detach();
            let _ = this.update(cx, |folder, cx| {
                if let Some(task) = folder.task.take() {
                    task.detach();
                }
                if folder.needs.get() > 0 {
                    folder.changes.anything();
                    folder.task = Some(folder.follow(cx));
                } else {
                    cx.default_global::<Recent>().0.remove(&folder.root);
                }
            });
        })
    }

    /// Shows what Git's index holds at once, and new files when they are found.
    fn first_look(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if self.listing.is_some() {
            return Task::ready(());
        }
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let look = async move { Listing::indexed(&root) };
            let listing = cx.background_spawn(look).await;
            let _ = this.update(cx, |folder, cx| {
                folder.listing = listing.map(Arc::new);
                cx.notify();
            });
        })
    }

    fn show(&mut self, look: Result<super::Look, String>, cx: &mut Context<Self>) {
        self.complete = true;
        #[cfg(test)]
        {
            self.looks += 1;
        }
        match look {
            Ok(look) => {
                self.error = None;
                self.listing = Some(look.listing);
                if look.edited.as_ref().is_none_or(|paths| !paths.is_empty()) {
                    cx.emit(Edited(look.edited));
                }
            }
            Err(error) => {
                self.listing = None;
                self.error = Some(error);
            }
        }
        cx.notify();
    }
}

/// The names that changed since the last look, shared with the watcher's thread.
#[derive(Clone)]
struct Changes {
    noted: Arc<Mutex<Noted>>,
    signal: async_channel::Sender<()>,
    woken: async_channel::Receiver<()>,
}

#[derive(Default)]
struct Noted {
    paths: BTreeSet<PathBuf>,
    anything: bool,
    /// Grows with every change, to tell when they pause.
    beat: usize,
    /// Says which changes don't matter.
    listing: Option<Arc<Listing>>,
}

impl Noted {
    fn waiting(&self) -> bool {
        self.anything || !self.paths.is_empty()
    }
}

impl Changes {
    fn new() -> Self {
        let (signal, woken) = async_channel::bounded(1);
        Self {
            noted: Arc::default(),
            signal,
            woken,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Noted> {
        self.noted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let _ = self.signal.try_send(());
    }

    async fn woken(&self) {
        let _ = self.woken.recv().await;
    }

    /// The next look has to look at everything.
    fn anything(&self) {
        let mut noted = self.lock();
        noted.anything = true;
        noted.paths.clear();
    }

    fn add<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) {
        let mut noted = self.lock();
        let waited = noted.waiting();
        for path in paths {
            let listing = noted.listing.as_ref();
            if listing.is_some_and(|list| list.touches(path) == Touch::Nothing) {
                continue;
            }
            noted.beat += 1;
            if noted.anything {
            } else if path.as_os_str().is_empty() || noted.paths.len() == MAX_CHANGES {
                noted.anything = true;
                noted.paths.clear();
            } else {
                noted.paths.insert(path.to_owned());
            }
        }
        // One signal is enough until somebody looks.
        if !waited && noted.waiting() {
            self.wake();
        }
    }

    fn take(&self) -> Option<BTreeSet<PathBuf>> {
        let mut noted = self.lock();
        let paths = std::mem::take(&mut noted.paths);
        (!std::mem::take(&mut noted.anything)).then_some(paths)
    }

    async fn settle(&self, executor: &BackgroundExecutor) {
        for _ in 0..PATIENCE {
            let before = self.lock().beat;
            executor.timer(QUIET).await;
            if self.lock().beat == before {
                break;
            }
        }
    }
}

/// Hears from the system what changes. macOS follows a whole tree at once.
/// Linux follows one folder at a time, so it only gets those with listed files.
struct Watch {
    watcher: notify::RecommendedWatcher,
    root: PathBuf,
    whole: bool,
}

impl Watch {
    fn start(root: &Path, changes: Changes) -> notify::Result<Self> {
        Self::start_with(root, changes, cfg!(target_os = "macos"))
    }

    fn start_with(root: &Path, changes: Changes, whole: bool) -> notify::Result<Self> {
        // The system names files by their real place.
        let root = root.canonicalize()?;
        let base = root.clone();
        let hear = move |event: notify::Result<notify::Event>| match event {
            Ok(event) if !event.kind.is_access() => {
                let lost = event.need_rescan();
                let place = |path: &PathBuf| match path.strip_prefix(&base) {
                    Ok(place) => Some(place.to_owned()),
                    // Something is unknown in a folder that holds this one.
                    Err(_) => (lost && base.starts_with(path)).then(PathBuf::new),
                };
                let mut places: Vec<_> = event.paths.iter().filter_map(place).collect();
                if lost && event.paths.is_empty() {
                    places.push(PathBuf::new());
                }
                changes.add(places.iter().map(PathBuf::as_path));
            }
            Ok(_) => {}
            Err(_) => changes.add([Path::new("")]),
        };
        let mut watch = Self {
            watcher: notify::recommended_watcher(hear)?,
            root,
            whole,
        };
        let mode = match whole {
            true => RecursiveMode::Recursive,
            false => RecursiveMode::NonRecursive,
        };
        watch.watcher.watch(&watch.root, mode)?;
        Ok(watch)
    }

    /// Follows what is at `start` and below it, apart from what `listing` ignores.
    fn cover(&mut self, start: &Path, listing: &Listing) -> notify::Result<()> {
        let mut folders = vec![start.to_owned()];
        while let Some(folder) = folders.pop() {
            let place = self.root.join(&folder);
            let Ok(entries) = std::fs::read_dir(&place) else {
                continue;
            };
            if let Err(error) = self.watcher.watch(&place, RecursiveMode::NonRecursive)
                && place.is_dir()
            {
                return Err(error);
            }
            let inside = entries.flatten().filter(|entry| {
                let kind = entry.file_type();
                kind.is_ok_and(|kind| kind.is_dir()) && entry.file_name() != ".git"
            });
            let inside = inside.map(|entry| folder.join(entry.file_name()));
            folders.extend(inside.filter(|path| listing.touches(path) != Touch::Nothing));
        }
        Ok(())
    }
}

/// Without room for more watches, Globe looks for itself from time to time.
fn cover(watch: &mut Option<Watch>, start: &Path, listing: &Listing) {
    if let Some(following) = watch
        && !following.whole
        && following.cover(start, listing).is_err()
    {
        *watch = None;
    }
}

#[cfg(test)]
mod tests;
