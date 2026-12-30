use crate::{Fault, Shared};
use globe_core::git::{
    Stop,
    issues::{
        Change, Client, Fields, Review,
        remote::{Edit, Reply, Request},
    },
};
use globe_engine::engine::{Space, cli::forge::clean_tracker_text};
use serde_json::Value;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Pending {
    id: String,
    until: Instant,
    review: Review,
}

// A socket has one current review. A different socket, even for the same
// pairing, must get a fresh snapshot before publishing.
#[derive(Default)]
pub(crate) struct Reviews(Mutex<Option<Pending>>);

impl Reviews {
    fn save(&self, pending: Pending) -> Result<(), Fault> {
        *self.0.lock().map_err(|_| Fault::Unavailable)? = Some(pending);
        Ok(())
    }

    fn take(&self, id: &str) -> Result<Pending, Fault> {
        let mut slot = self.0.lock().map_err(|_| Fault::Unavailable)?;
        if slot.as_ref().is_none_or(|p| p.id != id) {
            return Err(Fault::Stale);
        }
        slot.take()
            .filter(|p| p.until > Instant::now())
            .ok_or(Fault::Stale)
    }
}

fn prepare(client: &Client, edit: &Edit, stop: &Stop) -> Result<(Pending, Reply), Fault> {
    let issue = edit
        .number()
        .map(|number| client.issue(number, stop))
        .transpose()
        .map_err(|_| Fault::Unavailable)?;
    let change = match edit {
        Edit::Create { title, body } => Change::Create(Fields {
            title: title.clone(),
            body: body.clone(),
            ..Fields::default()
        }),
        Edit::Retitle { title, .. } => Change::Edit(Fields {
            title: title.clone(),
            ..Fields::from(issue.as_ref().ok_or(Fault::Invalid)?)
        }),
        Edit::Comment { body, .. } => Change::Comment(body.clone()),
        Edit::SetState { state, .. } => Change::SetState(*state),
    };
    let review = client
        .review(issue.as_ref(), change, stop)
        .map_err(|_| Fault::Unavailable)?;
    let target = client.target();
    let id = Uuid::new_v4().to_string();
    let reply = Reply::Review {
        review_id: id.clone(),
        viewer: review.viewer().into(),
        repository: format!("{}/{}", target.host.domain(), target.repository),
        current_title: issue.map(|i| i.title),
        change: edit.clone(),
    };
    Ok((
        Pending {
            id,
            until: Instant::now() + Duration::from_secs(300),
            review,
        },
        reply,
    ))
}

pub(crate) async fn change(shared: &Shared, space: Space, payload: Value) -> Result<Value, Fault> {
    if shared.guest || !shared.access.edit_issues {
        return Err(Fault::Denied);
    }
    let request: Request = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if request.project_id() != shared.project || request.project_id() != space.id() {
        return Err(Fault::Denied);
    }
    if !request.valid() {
        return Err(Fault::Invalid);
    }
    let engine = shared.engine.clone();
    let reply = match &request {
        Request::Review { change, .. } => {
            let edit = change.clone();
            let tracker = shared.tracker.clone();
            let (pending, reply) = shared
                .reads
                .perform(move |stop| {
                    let client = super::pinned(&tracker, &space)?;
                    if !engine.spaces().contains(&space) {
                        return Err(Fault::Stale);
                    }
                    let (pending, reply) = prepare(client, &edit, stop)?;
                    if let Reply::Review {
                        current_title: Some(title),
                        ..
                    } = &reply
                        && (title.contains(space.root.to_str().ok_or(Fault::Unavailable)?)
                            || clean_tracker_text(title, 4096) != *title)
                    {
                        return Err(Fault::Unavailable);
                    }
                    Ok((pending, reply))
                })
                .await?;
            if !reply.matches(&request) {
                return Err(Fault::Unavailable);
            }
            shared.issue_reviews.save(pending)?;
            reply
        }
        Request::Publish { review_id, .. } => {
            let pending = shared.issue_reviews.take(review_id)?;
            shared
                .reads
                .perform(move |stop| {
                    let mut attempted = false;
                    let number = pending
                        .review
                        .publish_if(|| {
                            if stop.stopped()
                                || Instant::now() >= pending.until
                                || !engine.spaces().contains(&space)
                            {
                                return Err("The review is no longer active.".into());
                            }
                            attempted = true;
                            Ok(())
                        })
                        .map_err(|_| {
                            if attempted {
                                Fault::Unknown
                            } else {
                                Fault::Stale
                            }
                        })?;
                    Ok(Reply::Published { number })
                })
                .await?
        }
    };
    serde_json::to_value(reply).map_err(|_| Fault::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Access, auth};
    use async_io::block_on;
    use globe_core::git::{self, Workspace};
    use globe_engine::engine::Engine;
    use serde_json::json;
    use std::fs;

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "private tracker fixture and throwaway Git config"
    )]
    fn retitle_preserves_other_fields_and_only_the_reviewing_socket_can_publish_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        git::init(&root).unwrap();
        fs::write(
            root.join(".git/config"),
            "[remote \"origin\"]\nurl = https://github.com/acme/app.git\n",
        )
        .unwrap();
        let script = root.join("tracker");
        globe_testing::script(
            &script,
            r#"#!/bin/sh
set -eu
dir=$(dirname "$0")
case "$6 $2" in
    'GET user') cat "$dir/viewer" ;;
    'GET repos/acme/app') echo '{"id":42,"full_name":"acme/app"}' ;;
    'GET repos/acme/app/issues/17') cat "$dir/issue" ;;
    'PATCH repos/acme/app/issues/17') cat >>"$dir/sent"; cat "$dir/result" ;;
    *) exit 3 ;;
esac
"#,
        );
        let viewer = root.join("viewer");
        fs::write(&viewer, r#"{"id":2,"login":"ada"}"#).unwrap();
        let mut data = json!({"id":181,"number":17,"title":"Old","body":"Keep this",
          "html_url":"https://github.com/acme/app/issues/17","state":"open","user":{"login":"sam"},
          "labels":[{"name":"bug"}],"assignees":[{"login":"ada"}],"comments":1,
          "created_at":"2026-09-14T14:00:00Z","updated_at":"2026-09-15T14:00:00Z"});
        fs::write(root.join("issue"), data.to_string()).unwrap();
        data["title"] = json!("New");
        fs::write(root.join("result"), data.to_string()).unwrap();
        let client = Client::with_program(&Workspace::repository(&root).unwrap(), script).unwrap();
        let space = Space {
            root: root.clone(),
            name: "Example".into(),
            symbol: "E".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        };
        let engine = Engine::new(None);
        engine.set_spaces(vec![space.clone()]);
        let access = Access {
            edit_issues: true,
            ..Default::default()
        };
        let shared = Shared::new(engine.clone(), space.id(), access, 0);
        let session = auth::Session {
            id: Uuid::new_v4(),
            access,
            guest: false,
            expiry: None,
            method: auth::Method::Bearer,
        };
        let first = shared.for_session(session);
        let second = shared.for_session(session);
        let edit = Edit::Retitle {
            number: 17,
            title: "New".into(),
        };
        let start = || {
            let (pending, reply) = prepare(&client, &edit, &Stop::default()).unwrap();
            assert!(reply.matches(&Request::Review {
                project_id: space.id(),
                change: edit.clone()
            }));
            let publish = json!({"action":"publish","projectId":space.id(),"reviewId":pending.id});
            first.issue_reviews.save(pending).unwrap();
            publish
        };
        let publish =
            |peer: &Shared, payload: &Value| block_on(change(peer, space.clone(), payload.clone()));
        let replaced = start();
        let payload = start();
        assert_eq!(publish(&first, &replaced), Err(Fault::Stale));
        assert_eq!(publish(&second, &payload), Err(Fault::Stale));
        assert!(!root.join("sent").exists());
        assert_eq!(
            publish(&first, &payload),
            Ok(json!({"kind":"published","number":17}))
        );
        assert_eq!(publish(&first, &payload), Err(Fault::Stale));
        let payload = start();
        fs::write(viewer, r#"{"id":3,"login":"joe"}"#).unwrap();
        assert_eq!(publish(&first, &payload), Err(Fault::Stale));
        let sent: Value = serde_json::from_slice(&fs::read(root.join("sent")).unwrap()).unwrap();
        assert_eq!(sent, json!({"title":"New"}));
        engine.shutdown();
    }
}
