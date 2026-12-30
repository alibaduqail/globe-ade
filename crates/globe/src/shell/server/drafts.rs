//! Only the desktop owns unsent drafts. A verified environment can have several
//! routes, and a new sign-in may have a narrower grant than the last one.
use super::{Draft, Server, Target, images::Recovery};
use crate::{saved_file, spaces::Saver};
use globe_core::portable::shareable_text;
use gpui::{App, Context, SharedString, Task, Window};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

const LIMIT: u64 = 4 << 20;

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) struct Key {
    pub(super) project: String,
    pub(super) thread: Option<String>,
}

// The first two fields also read the original text-only records.
#[derive(Serialize, Deserialize)]
struct Snapshot(
    Key,
    SharedString,
    #[serde(default, skip_serializing_if = "Recovery::is_empty")] Recovery,
);

impl Snapshot {
    fn eligible(&self) -> bool {
        let Self(key, text, recovery) = self;
        !key.project.trim().is_empty()
            && key.thread.as_ref().is_none_or(|id| !id.trim().is_empty())
            && (shareable_text(text) || (text.is_empty() && !recovery.is_empty()))
    }
}

pub(super) struct Store {
    path: PathBuf,
    saver: Saver,
    delay: Option<Task<()>>,
    _results: Task<()>,
}

fn read(path: &Path) -> io::Result<Vec<Snapshot>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => fs::File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
        || meta.len() > LIMIT
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut drafts: Vec<Snapshot> = serde_json::from_slice(&bytes)?;
    for Snapshot(_, _, recovery) in &mut drafts {
        if !recovery.validate() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(drafts)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn write(path: &Path, mut drafts: Vec<Snapshot>) -> io::Result<()> {
    for Snapshot(_, text, _) in &mut drafts {
        if text.trim().is_empty() {
            *text = SharedString::default();
        }
    }
    drafts.retain(Snapshot::eligible);
    if drafts.is_empty() {
        return remove(path);
    }
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let persist = |drafts: &[Snapshot]| -> io::Result<bool> {
        let file = saved_file::prepare(dir, |out| Ok(serde_json::to_writer(out, drafts)?))?;
        if file.as_file().metadata()?.len() > LIMIT {
            return Ok(false);
        }
        rustix::fs::fsync(file.as_file())?;
        file.persist(path)?;
        Ok(true)
    };
    let bytes: usize = drafts
        .iter()
        .map(|Snapshot(_, _, files)| files.bytes())
        .sum();
    if bytes <= LIMIT as usize && persist(&drafts)? {
        return Ok(());
    }
    // Keep edits and removals durable even if the files no longer fit.
    for Snapshot(_, _, recovery) in &mut drafts {
        recovery.omit_files();
    }
    if persist(&drafts)? {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Err(io::ErrorKind::InvalidData.into())
}

impl Server {
    fn open_drafts(&mut self, cx: &mut Context<Self>) {
        if self.store.is_some() || !self.can_operate() {
            return;
        }
        let (Some(profile), Some(config)) = (&self.preferences, &self.config) else {
            return;
        };
        let environment = &config.environment_id;
        if environment.trim().is_empty() {
            return;
        }
        let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, environment.as_bytes());
        let path = profile.with_file_name(format!("server-drafts-{id}.json"));
        let Ok(drafts) = read(&path) else {
            self.problem = Some("Couldn’t read saved drafts. The file was left untouched.".into());
            return;
        };
        for Snapshot(key, text, recovery) in drafts.into_iter().filter(Snapshot::eligible) {
            self.drafts.entry(key).or_insert(Draft {
                text,
                recovery,
                ..Default::default()
            });
        }
        let saver = Saver::new(cx.background_executor().clone());
        let outcomes = saver.outcomes.clone();
        let results = cx.spawn(async move |this, cx| {
            while let Ok(result) = outcomes.recv().await {
                if let Err(error) = result {
                    let _ = this.update(cx, |s, cx| {
                        s.problem = Some(if error.kind() == io::ErrorKind::FileTooLarge {
                            "Draft storage is full. Check the text and reattach files after restarting.".into()
                        } else {
                            "Couldn’t save drafts on this computer.".into()
                        });
                        cx.notify();
                    });
                }
            }
        });
        self.store = Some(Store {
            path,
            saver,
            delay: None,
            _results: results,
        });
    }

    pub(super) fn schedule_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(store) = &mut self.store {
            store.delay = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                let _ = this.update(cx, |s, cx| s.remember(cx));
            }));
        }
    }

    pub(super) fn save_drafts(&self) {
        if let Some(store) = &self.store {
            let path = store.path.clone();
            let drafts = self
                .drafts
                .iter()
                .map(|(key, draft)| {
                    Snapshot(
                        key.clone(),
                        draft.text.clone(),
                        draft.recovery.snapshot(&draft.images),
                    )
                })
                .collect();
            store.saver.save(move || write(&path, drafts));
        }
    }

    pub(super) fn finish_drafts(&mut self, cx: &mut App) {
        let Some(store) = &mut self.store else { return };
        store.delay = None;
        self.remember(cx);
        if let Some(store) = &self.store {
            store.saver.finish();
        }
    }

    pub(super) fn discard_drafts(&mut self) -> io::Result<()> {
        if let Some(store) = &self.store {
            store.saver.finish();
            remove(&store.path)?;
        }
        self.store = None;
        Ok(())
    }

    pub(super) fn draft_key(&self) -> Option<Key> {
        Some(Key {
            project: self.draft_project.clone()?,
            thread: match self.selected.as_ref()? {
                Target::New(_) => None,
                Target::Thread(id) => Some(id.clone()),
            },
        })
    }

    pub(super) fn composer_project(&self) -> Option<String> {
        if !self.can_operate() {
            return None;
        }
        let id = match self.selected.as_ref()? {
            Target::New(id) => id,
            Target::Thread(_) => &self.summary()?.project_id,
        };
        self.project(id)
            .filter(|project| !project.id.is_empty())
            .map(|project| project.id.clone())
    }

    pub(super) fn refresh_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_drafts(cx);
        let project = self.composer_project();
        // A disappearing row can be archived or temporarily missing. Retain
        // the old binding until the server supplies a concrete replacement.
        if self.selected.is_none()
            || self.draft_project == project
            || (project.is_none() && self.can_operate() && self.summary().is_none())
        {
            return;
        }
        if self.draft_project.is_some() {
            self.remember(cx);
        } else if !self.draft.read(cx).value().is_empty() || !self.images.is_empty() {
            self.draft_project = project;
            return;
        }
        self.draft_project = project;
        self.images.clear();
        self.steer = None;
        self.preparing = None;
        self.model = None;
        self.plan = false;
        self.restore_draft(window, cx);
    }

    pub(super) fn restore_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = SharedString::default();
        self.recovery = Recovery::default();
        if let Some(key) = self.draft_key()
            && let Some(draft) = self.drafts.get(&key)
        {
            if let Some(choice) = &draft.choice {
                self.model.clone_from(&choice.model);
                self.workspace = choice.workspace;
                self.plan = choice.plan;
            }
            self.images.clone_from(&draft.images);
            self.recovery.clone_from(&draft.recovery);
            text = draft.text.clone();
        }
        self.draft
            .update(cx, |field, cx| field.set_value(text, window, cx));
    }
}
