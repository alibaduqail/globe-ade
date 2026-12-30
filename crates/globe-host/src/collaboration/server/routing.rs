//! Only a host-configured project lead may select a worker. The worker never
//! inherits the admin's prompt, credentials, or the rest of the conversation.
use super::*;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    worker: String,
    task: String,
    pull: Option<u64>,
}

pub(in crate::collaboration) fn workers(
    project: &Path,
) -> Result<BTreeMap<String, PathBuf>, String> {
    let Some(config) = std::env::var_os("GLOBE_TEAM_WORKERS") else {
        return Ok(BTreeMap::new());
    };
    let invalid = "Set GLOBE_TEAM_WORKERS to a JSON object mapping short worker names to private executables.";
    let mut workers: BTreeMap<String, PathBuf> =
        serde_json::from_str(config.to_str().ok_or(invalid)?).map_err(|_| invalid)?;
    for (name, path) in &mut workers {
        if name.is_empty()
            || name.len() > 32
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(invalid.into());
        }
        *path = lead_path(project, Some(path))
            .map_err(|_| format!("Check the private executable for {name}."))?;
    }
    Ok(workers)
}

impl Host {
    pub(super) fn answer(
        &self,
        path: PathBuf,
        id: u64,
        text: String,
        token: &str,
    ) -> Option<String> {
        let mut input = json!({"version":1,"admin":id,"repository":self.repo,"message":text});
        if !self.workers.is_empty() {
            input.as_object_mut()?.insert(
                "workers".into(),
                json!(self.workers.keys().collect::<Vec<_>>()),
            );
        }
        let reply = self.run_adapter(path, input)?;
        let Ok(job) = serde_json::from_str::<Assignment>(&reply) else {
            return Some(reply);
        };
        let Some(path) = self.workers.get(&job.worker) else {
            return Some(
                "The project lead requested a worker that this host hasn’t enabled.".into(),
            );
        };
        let path = lead_path(&self.project, Some(path)).ok()?;
        let name = &job.worker;
        let head = {
            let mut store = self.lock().ok()?;
            let actor = store.identity(token).ok()?;
            if actor.id != id || actor.role != Role::Admin || job.task.trim().is_empty() {
                return None;
            }
            let head =
                if let Some(number) = job.pull {
                    let view = store.view(token).ok()?;
                    let Some(p) = view.pulls.iter().find(|p| {
                        p.number == number && matches!(p.status.as_str(), "Open" | "Draft")
                    }) else {
                        return Some(
                            "Track the open pull request before assigning a worker to it.".into(),
                        );
                    };
                    let rev = p.head.chars().take(8).collect::<String>();
                    store
                        .system(
                            Room::Pull(number),
                            format!("{name} started work on {rev} for {}.", actor.name),
                        )
                        .ok()?;
                    Some(p.head.clone())
                } else {
                    None
                };
            store
                .system(Room::Lead, format!("Assigned to {name}\n{}", job.task))
                .ok()?;
            head
        };
        let result=self.run_adapter(path,json!({"version":1,"admin":id,"repository":self.repo,"task":job.task,"pull":job.pull,"head":head}));
        if let (Some(number), Some(head)) = (job.pull, head) {
            let state = if result.is_some() {
                "finished"
            } else {
                "couldn’t finish"
            };
            let rev = head.chars().take(8).collect::<String>();
            self.lock()
                .ok()?
                .system(
                    Room::Pull(number),
                    format!("{name} {state} the task on {rev}."),
                )
                .ok()?;
        }
        Some(match result {
            Some(text) => format!("{name} reported back\n{text}"),
            None => {
                format!("{name} couldn’t complete the task. Check the host’s worker configuration.")
            }
        })
    }
}
