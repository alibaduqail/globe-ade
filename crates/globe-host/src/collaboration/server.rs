mod routing;
use super::*;
use globe_core::{
    collab::Role,
    process::{self, Leftovers, Limit},
};
pub(super) use routing::workers;
use std::{
    os::unix::net::UnixListener,
    process::Stdio,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub(super) struct Listener {
    stopped: Arc<AtomicBool>,
    path: PathBuf,
    #[cfg(test)]
    task: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        // Wake accept without blocking the window on a worker or network IO.
        let path = self.path.clone();
        let _ = thread::Builder::new()
            .name("close-team".into())
            .spawn(move || {
                let _ = UnixStream::connect(path);
            });
    }
}

struct Host {
    store: Mutex<Store>,
    project: PathBuf,
    repo: Option<String>,
    lead: Option<PathBuf>,
    workers: BTreeMap<String, PathBuf>,
    task: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    looking: Mutex<()>,
    stopped: Arc<AtomicBool>,
    _lock: File,
}

impl Listener {
    #[cfg(test)]
    pub(super) fn finish_lead(&self) -> Result<(), String> {
        let worker = self
            .task
            .lock()
            .map_err(|_| "Task lock failed")?
            .take()
            .ok_or("No active task")?;
        worker.join().map_err(|_| "Task failed".to_string())
    }

    pub(super) fn start(
        dir: &Path,
        project: &Path,
        path: &Path,
        profile: &Profile,
    ) -> Result<Self, String> {
        let lock = File::open(dir).map_err(failure)?;
        lock.try_lock().map_err(
            |_| "This workspace is already open. Close its other window or try again shortly.",
        )?;
        let store = Store::open(&dir.join("profile/data"))?;
        let repo = store.view(&profile.token)?.repo;
        let stopped = Arc::new(AtomicBool::new(false));
        let task = Arc::new(Mutex::new(None));
        let host = Arc::new(Host {
            store: Mutex::new(store),
            repo,
            project: project.to_owned(),
            lead: profile.lead.clone(),
            workers: profile.workers.clone(),
            task: task.clone(),
            looking: Mutex::new(()),
            stopped: stopped.clone(),
            _lock: lock,
        });
        if path.try_exists().map_err(failure)? {
            use std::os::unix::fs::FileTypeExt;
            if !path
                .symlink_metadata()
                .map_err(failure)?
                .file_type()
                .is_socket()
            {
                return Err("The team endpoint is not a socket.".into());
            }
            fs::remove_file(path).map_err(failure)?;
        }
        let listener = UnixListener::bind(path).map_err(failure)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(failure)?;
        let endpoint = path.to_owned();
        thread::Builder::new()
            .name("globe-team".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if host.stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let mut stream = match incoming {
                        Ok(s) => s,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    if Arc::strong_count(&host) > 12 || socket::same_user(&stream).is_err() {
                        continue;
                    }
                    let h = host.clone();
                    let _ = thread::Builder::new()
                        .name("team-request".into())
                        .spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                            if let Ok(request) = read_frame::<Envelope>(&mut stream, REQUEST_LIMIT)
                            {
                                let result = h.dispatch(request);
                                let _ = write_frame(&mut stream, &result, REPLY_LIMIT);
                            }
                        });
                }
                let _ = fs::remove_file(endpoint);
            })
            .map_err(failure)?;
        Ok(Self {
            path: path.to_owned(),
            stopped,
            #[cfg(test)]
            task,
        })
    }
}

impl Host {
    fn lock(&self) -> Result<MutexGuard<'_, Store>, String> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(OFFLINE.into());
        }
        self.store.lock().map_err(|_| "Reopen the team.".to_owned())
    }
    fn dispatch(self: &Arc<Self>, env: Envelope) -> Result<Reply, String> {
        if env.version != VERSION || env.credential.len() > 256 {
            return Err(INVALID.into());
        }
        let token = &env.credential;
        match env.request {
            Request::Redeem => self.lock()?.redeem(token).map(Reply::Credential),
            Request::Sync(since) => {
                let store = self.lock()?;
                let rev = store.revision(token)?;
                let change = (since != Some(rev))
                    .then(|| store.changes(token, since.unwrap_or_default()))
                    .transpose()?;
                Ok(Reply::View {
                    change,
                    runner: self.lead.is_some(),
                })
            }
            Request::Download(id) => {
                let (name, data) = self.lock()?.file(token, id)?;
                Ok(Reply::File(name, data))
            }
            Request::Track(number) => {
                self.lock()?.identity(token)?;
                if number == 0 || number > i32::MAX as u64 {
                    return Err("Enter a valid pull request number.".into());
                }
                let repo = self
                    .repo
                    .as_deref()
                    .ok_or("GitHub sharing is off for this team.")?;
                let _gate = self
                    .looking
                    .try_lock()
                    .map_err(|_| "Another pull request is refreshing. Try again shortly.")?;
                if !github::origin_name(&self.project)?.eq_ignore_ascii_case(repo) {
                    return Err(
                        "The host repository changed. Restore its original GitHub origin.".into(),
                    );
                }
                let pull=github::team::lookup(&self.project,number).map_err(|_|"The team host couldn’t read that pull request. Check the number and GitHub sign-in.")?;
                if !pull
                    .url
                    .eq_ignore_ascii_case(&format!("https://github.com/{repo}/pull/{number}"))
                    || pull.number != number
                {
                    return Err("GitHub returned a different pull request.".into());
                }
                let mut store = self.lock()?;
                store.identity(token)?;
                store.observe(pull)?;
                Ok(Reply::Applied(None))
            }
            Request::Change(command) => {
                let mut store = self.lock()?;
                let lead = match (&self.lead, &command) {
                    (
                        Some(program),
                        Command::Post {
                            room: Room::Lead,
                            body,
                            file: None,
                            ..
                        },
                    ) => {
                        if store.replayed_post(token, &command)? {
                            return Ok(Reply::Applied(None));
                        }
                        let who = store.identity(token)?;
                        if who.role != Role::Admin {
                            return Err("Only admins can direct the project lead.".into());
                        }
                        let task = self
                            .task
                            .try_lock()
                            .map_err(|_| "The project lead is busy.")?;
                        if task.as_ref().is_some_and(|job| !job.is_finished()) {
                            return Err("The project lead is still working. Send your message after it replies.".into());
                        }
                        Some((
                            task,
                            lead_path(&self.project, Some(program))?,
                            who.id,
                            body.clone(),
                        ))
                    }
                    (
                        Some(_),
                        Command::Post {
                            room: Room::Lead, ..
                        },
                    ) => return Err("Send the project lead text only.".into()),
                    _ => None,
                };
                let result = store.apply(token, command)?;
                drop(store);
                if let Some((mut task, path, id, text)) = lead {
                    *task = self.ask(path, id, text, token.clone());
                }
                Ok(Reply::Applied(result))
            }
        }
    }

    fn ask(
        self: &Arc<Self>,
        path: PathBuf,
        id: u64,
        text: String,
        token: String,
    ) -> Option<thread::JoinHandle<()>> {
        let host = self.clone();
        let worker = thread::Builder::new()
            .name("project-lead".into())
            .spawn(move || {
                let answer = host.answer(path, id, text, &token).unwrap_or_else(|| {
                    "No answer from the project lead. Check the host’s runner configuration.".into()
                });
                if let Ok(mut store) = host.lock() {
                    let _ = store.system(Room::Lead, answer);
                }
            });
        if worker.is_err()
            && let Ok(mut store) = self.lock()
        {
            let _ = store.system(Room::Lead, "Could not start the project lead.".into());
        }
        worker.ok()
    }

    // No inherited credentials, working tree, sibling messages, or shell command
    // supplied by a client. The host opts into one trusted adapter per project.
    fn run_adapter(&self, path: PathBuf, input: serde_json::Value) -> Option<String> {
        let tmp = saved_file::prepare(&std::env::temp_dir(), |file| {
            Ok(serde_json::to_writer(file, &input)?)
        })
        .ok()?;
        let mut command = std::process::Command::new(path);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .stdin(Stdio::from(tmp.reopen().ok()?))
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let result = process::capture(
            &mut command,
            Duration::from_secs(90),
            Limit::Complete(8192),
            Leftovers::Stop,
            |_| self.stopped.load(Ordering::Acquire),
        )
        .ok()?;
        if !result.status.success() {
            return None;
        }
        let msg = String::from_utf8(result.stdout).ok()?;
        if !globe_core::portable::shareable_text(&msg) {
            return None;
        }
        (!msg.trim().is_empty()).then(|| msg.trim().to_owned())
    }
}

pub(super) fn lead_path(project: &Path, configured: Option<&Path>) -> Result<PathBuf, String> {
    let error = "Set GLOBE_TEAM_LEAD to an absolute, private executable on the host before enabling the project lead.";
    let path = match configured {
        Some(p) => p.to_owned(),
        None => PathBuf::from(std::env::var_os("GLOBE_TEAM_LEAD").ok_or(error)?),
    };
    let meta = path.symlink_metadata().map_err(|_| error)?;
    if !path.is_absolute()
        || !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o022 != 0
        || meta.mode() & 0o100 == 0
    {
        return Err(error.into());
    }
    let real = path.canonicalize().map_err(|_| error)?;
    let parent = real.parent().ok_or(error)?.metadata().map_err(|_| error)?;
    if parent.mode() & 0o022 != 0 || parent.uid() != rustix::process::geteuid().as_raw() {
        return Err(error.into());
    }
    if real.starts_with(project.canonicalize().map_err(|_| error)?)
        || configured.is_some_and(|p| p != real)
    {
        return Err(
            "Keep the project lead executable in a private directory outside this checkout.".into(),
        );
    }
    Ok(real)
}
