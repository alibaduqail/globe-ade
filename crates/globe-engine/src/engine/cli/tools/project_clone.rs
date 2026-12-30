use super::{
    DesktopAction, InteractionMode, Permissions, Reply, ThreadHandle, controls, desktop,
    devices::Owner, independent, projects::Environment,
};
use crate::{
    engine::{Rejection, SupervisedId, serve},
    saved_file,
};
use globe_core::{
    git::{CloneSource, Stop, agent_clone::Destination},
    policy::{self, Capability},
    workspace_files::{open_physical_root, open_relative},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const INVALID: &str =
    "Enter one public HTTPS Git URL without credentials, or a provider and repository.";
const STALE: &str =
    "Cloning requires the original live local chat with full access outside plan mode.";
const UNKNOWN: &str =
    "Globe couldn’t confirm the clone receipt. Check the destination before trying again.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Protocol {
    Auto,
    Https,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectClone {
    environment_id: Option<Environment>,
    client_request_id: Option<String>,
    remote_url: Option<String>,
    provider: Option<String>,
    repository: Option<String>,
    protocol: Option<Protocol>,
    destination_path: String,
}

struct Source {
    url: String,
    repository: Value,
    git: CloneSource,
}

impl ProjectClone {
    fn source(&self) -> Result<Source, String> {
        let (url, repository) = match (
            self.remote_url.as_deref(),
            self.provider.as_deref(),
            self.repository.as_deref(),
        ) {
            (Some(url), None, None) => (url.to_owned(), Value::Null),
            (None, Some(provider @ ("github" | "gitlab")), Some(name)) => {
                let host = if provider == "github" {
                    "github.com"
                } else {
                    "gitlab.com"
                };
                let name = name.strip_suffix(".git").unwrap_or(name);
                if name.len() > 1024
                    || !name.contains('/')
                    || (provider == "github" && name.matches('/').count() != 1)
                    || name.split('/').any(|s| {
                        matches!(s, "" | "." | "..")
                            || !s
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                    })
                {
                    return Err(INVALID.into());
                }
                let url = format!("https://{host}/{name}.git");
                let info = json!({
                    "provider":provider, "nameWithOwner":name,
                    "url":format!("https://{host}/{name}"), "sshUrl":format!("git@{host}:{name}.git")
                });
                (url, info)
            }
            _ => return Err(INVALID.into()),
        };
        if url.len() > 1024
            || !url.starts_with("https://")
            || !url.is_ascii()
            || url.chars().any(char::is_whitespace)
            || !url::Url::parse(&url).is_ok_and(|parsed| parsed.as_str() == url)
        {
            return Err(INVALID.into());
        }
        let git = CloneSource::parse(&url).map_err(|_| INVALID)?;
        Ok(Source {
            url,
            repository,
            git,
        })
    }
}

fn caller(parent: &ThreadHandle, key: &str, peer: &UnixStream) -> Result<Owner, String> {
    let engine = &parent.engine;
    let policy = policy::current();
    policy.require(Capability::Desktop)?;
    if !serve::there(peer) || !engine.service_ready(&parent.slot.space) {
        return Err(STALE.into());
    }
    let project = engine
        .spaces()
        .into_iter()
        .find(|space| space.id() == parent.slot.space)
        .ok_or(STALE)?;
    if !project.root.is_dir() || project.root.canonicalize().as_ref().ok() != Some(&project.root) {
        return Err(STALE.into());
    }
    parent
        .read_open(|thread| {
            let record = thread.record();
            let full = (Permissions::Bypass, InteractionMode::Default);
            if !thread.permits_tools(key)
                || !independent::can_launch(thread)
                || record.origin.is_some()
                || thread.held()
                || thread.stopping()
                || record.project != project.root
                || (record.permissions, record.interaction) != full
                || thread.agent_modes() != Some(full)
                || !parent.in_project(&super::lock(&engine.0.lists), &project)
            {
                return Err(STALE.into());
            }
            policy.check_mode(record.permissions)?;
            engine.catalog().check_policy(thread.active_choice())?;
            Owner::current(thread).ok_or_else(|| STALE.to_owned())
        })
        .ok_or(STALE)?
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    fingerprint: [u8; 32],
    cwd: PathBuf,
}

impl Receipt {
    fn read(profile: &Path, id: &SupervisedId) -> Result<Option<PathBuf>, String> {
        let path = Path::new("project-clones").join(&id.command);
        let root = open_physical_root(profile).map_err(|_| UNKNOWN)?;
        let file = match open_relative(&root, &path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(UNKNOWN.into()),
        };
        let receipt: Self = serde_json::from_reader(file.take(8192)).map_err(|_| UNKNOWN)?;
        if receipt.fingerprint != id.fingerprint {
            return Err("That request ID was used for a different clone.".into());
        }
        Ok(Some(receipt.cwd))
    }

    fn save(&self, profile: &Path, id: &SupervisedId) -> io::Result<()> {
        let directory = profile.join("project-clones");
        saved_file::private_folder(profile, &directory, true)?;
        let file = saved_file::prepare(&directory, |out| {
            serde_json::to_writer(out, self).map_err(io::Error::other)
        })?;
        file.as_file().sync_all()?;
        file.persist_noclobber(directory.join(&id.command))?;
        Ok(())
    }
}

impl ProjectClone {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
        change: &str,
    ) -> Result<Reply, String> {
        let source = self.source()?;
        self.execute(parent, key, peer.ok_or(STALE)?, change, source)
    }

    fn execute(
        &self,
        parent: &ThreadHandle,
        key: &str,
        peer: &UnixStream,
        change: &str,
        source: Source,
    ) -> Result<Reply, String> {
        let original = caller(parent, key, peer)?;
        let check = || {
            if caller(parent, key, peer)? == original {
                Ok(())
            } else {
                Err(STALE.to_owned())
            }
        };
        let profile = parent
            .engine
            .0
            .archive
            .as_ref()
            .and_then(|archive| archive.writable_root())
            .ok_or(STALE)?
            .canonicalize()
            .map_err(|_| STALE)?;
        let mut id = controls::receipt(
            parent,
            self.client_request_id.as_deref(),
            change,
            &("project-clone", self),
        )?;
        if self.client_request_id.is_none() {
            // Rewind reuses turn numbers with a new agent. Agent numbers restart with the host.
            let scope = format!(
                "orbit.clone.{}.{}.{}.{}",
                parent.engine.0.run, original.thread, original.agent, original.turn
            );
            let namespace = Uuid::new_v5(&Uuid::NAMESPACE_OID, scope.as_bytes());
            id.command = format!("orbit.clone.{}", Uuid::new_v5(&namespace, &id.fingerprint));
        }
        let result =
            |cwd: &Path| json!({"cwd":cwd,"remoteUrl":source.url,"repository":source.repository});
        // A changed retry after restart must not claim the original command ID.
        if let Some(cwd) = Receipt::read(&profile, &id)? {
            check()?;
            return Ok(Reply::Tool(result(&cwd)));
        }
        let perform = || -> Result<Value, String> {
            let target = Destination::inspect(&self.destination_path, &profile)?;
            let available = || {
                check()?;
                if parent
                    .engine
                    .spaces()
                    .iter()
                    .any(|space| target.matches_root(&space.root))
                {
                    return Err("Choose a destination that is not already a Globe project.".into());
                }
                Ok(())
            };
            available()?;
            let destination = target.path().to_str().ok_or(INVALID)?;
            let project = &parent.slot.space;
            let approved = desktop::private(
                parent,
                key,
                Some(peer),
                DesktopAction::ProjectClone {
                    project: project.clone(),
                    source: source.url.clone(),
                    destination: destination.into(),
                },
                Duration::from_secs(300),
            )?;
            let reviewed = json!({"project":project,"source":source.url,"destination":destination});
            if !matches!(approved, Reply::Tool(value) if value == reviewed) {
                return Err("The reviewed clone was not approved.".into());
            }
            let stop = Stop::default();
            let start = Instant::now();
            std::thread::scope(|scope| {
                let (done, wait) = mpsc::channel::<()>();
                let cancel = stop.clone();
                let live = &check;
                scope.spawn(move || {
                    while wait.recv_timeout(Duration::from_secs(1))
                        == Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        if start.elapsed() >= Duration::from_secs(3200) || live().is_err() {
                            cancel.now();
                            break;
                        }
                    }
                });
                let cloned = target.clone_if(&source.git, &stop, available);
                drop(done);
                cloned
            })?;
            let receipt = Receipt {
                fingerprint: id.fingerprint,
                cwd: target.path().into(),
            };
            receipt.save(&profile, &id).map_err(|_| UNKNOWN)?;
            Ok(result(&receipt.cwd))
        };
        let reply = controls::once(parent, key, &id, || perform().map_err(Rejection::Failed))?;
        check()?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        archive::Worker,
        engine::{Engine, Feed, Space, window::test_pair},
        history::Record,
        models::Model,
        thread::{Action, State, Thread},
    };
    use async_io::{Timer, block_on};
    use futures_lite::future::FutureExt;
    use std::{fs, net::Shutdown, thread};

    fn start(window: &Engine, root: &Path, permissions: Permissions) -> (ThreadHandle, String) {
        let engine = window.test_owner();
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        engine.set_spaces(vec![Space {
            root: project.clone(),
            name: "Demo".into(),
            symbol: "D".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: Some(false),
        }]);
        engine.loaded(&project);
        let program = root.join("provider");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
while test "$1" != --mcp-config; do shift; done
cat "$2" > config
IFS= read -r line
printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
while IFS= read -r line; do
    case "$line" in
        *interrupt*) printf '%s\n' '{"type":"result","subtype":"success","session_id":"test","terminal_reason":"aborted_tools"}' ;;
    esac
done
"#,
        );
        engine.use_program(program);
        let mut record = Record::new(project.clone());
        record.permissions = permissions;
        let parent = engine.adopt(record, Model::default());
        let key = submit(&parent, &project);
        (parent, key)
    }

    fn wait_for(parent: &ThreadHandle, ready: impl Fn(&Thread) -> bool) {
        let watch = parent.watch(None).unwrap();
        block_on(
            async {
                while !parent.read(&ready) {
                    assert_ne!(parent.state(), State::Error);
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                panic!("The scripted provider stalled at {:?}", parent.state());
            }),
        );
    }

    fn submit(parent: &ThreadHandle, project: &Path) -> String {
        parent
            .desk(Action::Submit("Clone a project".into()))
            .unwrap();
        wait_for(parent, |t| t.record().session.info().is_some());
        let config: Value =
            serde_json::from_slice(&fs::read(project.join("config")).unwrap()).unwrap();
        config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn full_access_clone_needs_exact_consent_rechecks_the_live_turn_and_replays_after_cache_loss() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let worker = Worker::start(root.join("data")).with_agent_tools("/bin/false".into());
        let archive = worker.archive.clone();
        let window = test_pair::open(Some(worker), Some(archive));
        let (peer, provider) = UnixStream::pair().unwrap();
        let (limited, key) = start(&window, &root, Permissions::Manual);
        assert!(caller(&limited, &key, &peer).is_err());
        let (parent, key) = start(&window, &root, Permissions::Bypass);
        let repository = root.join("fixture");
        fs::create_dir(&repository).unwrap();
        globe_core::git::init(&repository).unwrap();
        let empty = root.join("empty");
        let alias = root.join("registered");
        fs::create_dir(&empty).unwrap();
        std::os::unix::fs::symlink(&empty, &alias).unwrap();
        let host = parent.engine.clone();
        let mut registered = host.spaces();
        registered.push(Space {
            root: alias,
            ..registered[0].clone()
        });
        let feed = window.feed();
        let desktop = window.clone();
        let reviews = thread::spawn(move || {
            let mut prompts = Vec::new();
            while let Ok(event) = feed.recv_blocking() {
                if let Feed::DesktopTool {
                    id,
                    action:
                        DesktopAction::ProjectClone {
                            project,
                            source,
                            destination,
                        },
                    ..
                } = event
                {
                    let mut reply =
                        json!({"project":project,"source":source,"destination":destination});
                    prompts.push(reply.clone());
                    let choice = if destination.ends_with("/decline") {
                        Err("Declined".into())
                    } else {
                        if destination.ends_with("/modified") {
                            reply["destination"] = json!("/other");
                        }
                        if destination.ends_with("/taken") {
                            fs::write(&destination, "mine").unwrap();
                        }
                        if destination.ends_with("/empty") {
                            host.set_spaces(registered.clone());
                        }
                        if destination.ends_with("/disconnected") {
                            provider.shutdown(Shutdown::Both).unwrap();
                        }
                        Ok(reply)
                    };
                    desktop.answer_desktop_tool(id, choice);
                }
            }
            prompts
        });
        let url = "https://example.invalid/team/app.git";
        let execute = |key: &str, name: &str, id: Option<&str>| -> Result<Value, String> {
            let request: ProjectClone = serde_json::from_value(json!({
                "remoteUrl":url,"destinationPath":root.join(name),"clientRequestId":id
            }))
            .unwrap();
            let mut source = request.source()?;
            source.git = CloneSource::parse(repository.to_str().unwrap())?;
            let Reply::Tool(value) = request.execute(&parent, key, &peer, "call", source)? else {
                panic!("Expected a clone result")
            };
            Ok(value)
        };
        let call = |name: &str, id: &str| execute(&key, name, Some(id));
        for name in ["decline", "modified", "taken"] {
            assert!(call(name, name).is_err());
            assert!(!root.join(name).is_dir());
        }
        assert_eq!(fs::read_to_string(root.join("taken")).unwrap(), "mine");
        let receipt = call("checkout", "copy").unwrap();
        assert_eq!(
            receipt,
            json!({"cwd":root.join("checkout"),"remoteUrl":url,"repository":null})
        );
        assert!(root.join("checkout/.git/HEAD").is_file());
        assert_eq!(parent.engine.spaces().len(), 1);
        fs::rename(root.join("checkout"), root.join("moved")).unwrap();
        assert_eq!(call("checkout", "copy").unwrap(), receipt);
        *crate::engine::lock(&parent.engine.0.outcomes) = Default::default();
        assert!(call("other", "copy").is_err());
        assert_eq!(call("checkout", "copy").unwrap(), receipt);
        assert!(!root.join("checkout").exists());
        assert!(!root.join("other").exists());
        // Register an alias during the first review. A fresh request must be refused before review.
        for id in ["during-review", "already-registered"] {
            assert!(
                call("empty", id)
                    .unwrap_err()
                    .contains("already a Globe project")
            );
            assert!(empty.read_dir().unwrap().next().is_none());
        }
        let first = execute(&key, "implicit", None).unwrap();
        fs::rename(root.join("implicit"), root.join("first")).unwrap();
        assert_eq!(execute(&key, "implicit", None).unwrap(), first);
        assert!(!root.join("implicit").exists());

        parent.desk(Action::Stop).unwrap();
        wait_for(&parent, |t| !t.at_work() && t.saving_reply().is_none());
        let review = parent.read(|t| t.review_rewind(0)).unwrap();
        parent
            .desk(Action::KeepDraft(review.prompt().clone()))
            .unwrap();
        parent.rewind(review.keep_files()).unwrap();
        let next = submit(&parent, &root.join("project"));
        *crate::engine::lock(&parent.engine.0.outcomes) = Default::default();
        assert_eq!(execute(&next, "checkout", Some("copy")).unwrap(), receipt);
        assert!(!root.join("checkout").exists());
        execute(&next, "implicit", None).unwrap();
        assert!(root.join("implicit/.git/HEAD").is_file());
        assert!(execute(&next, "disconnected", Some("final")).is_err());
        assert!(!root.join("disconnected").exists());
        drop(window.feed());
        let prompts = reviews.join().unwrap();
        assert_eq!(prompts.len(), 8);
        assert_eq!(
            prompts[3],
            json!({"project":parent.slot.space,"source":url,"destination":root.join("checkout")})
        );
        window.shutdown();
    }

    #[test]
    fn a_clone_names_one_anonymous_https_source_without_a_fallback() {
        let resolve = |src: Value| {
            let mut args = src;
            args["destinationPath"] = json!("/tmp/app");
            serde_json::from_value::<ProjectClone>(args)
                .ok()?
                .source()
                .ok()
        };
        let source =
            resolve(json!({"provider":"github","repository":"team/app","protocol":"auto"}))
                .unwrap();
        assert_eq!(source.url, "https://github.com/team/app.git");
        assert_eq!(source.repository["nameWithOwner"], "team/app");
        assert_eq!(source.repository["url"], "https://github.com/team/app");
        let direct =
            resolve(json!({"remoteUrl":"https://code.example/group/app.git","protocol":"https"}))
                .unwrap();
        assert_eq!(direct.url, "https://code.example/group/app.git");
        assert!(direct.repository.is_null());
        for denied in [
            json!({}),
            json!({"repository":"team/app"}),
            json!({"provider":"github","repository":"team/../other"}),
            json!({"provider":"github","repository":"team/app","remoteUrl":"https://code.example/other"}),
            json!({"provider":"github","repository":"team/app","protocol":"ssh"}),
            json!({"remoteUrl":"https://code.example/team/app","environmentId":"linked"}),
            json!({"remoteUrl":"https://code.example/team/app","approved":true}),
            json!({"remoteUrl":"https://code.example/team/app","scripts":[]}),
        ] {
            assert!(resolve(denied).is_none());
        }
        for url in [
            "/tmp/local",
            "file:///tmp/local",
            "ext::anything",
            "--upload-pack=command",
            "git@example.org:team/app",
            "ssh://git@example.org/team/app",
            "http://example.org/app",
            "https://example.org/team/app?token=private",
            "https://user:secret@example.org/app",
            "https://example.org/team/ghp_secret",
            "https://example.org/team/app\n",
            "https://example.org/team/\u{202e}app",
        ] {
            assert!(resolve(json!({"remoteUrl":url})).is_none());
        }
    }
}
