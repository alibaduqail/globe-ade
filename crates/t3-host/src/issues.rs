mod change;
use crate::{Fault, Shared};
pub(super) use change::{Reviews, change};
use globe_core::git::{
    Workspace,
    issues::{
        Client, Filter, Issue,
        browse::{self, Comment, Items, Page, Query, Request, Summary},
    },
};
use globe_engine::engine::{Space, cli::forge::clean_tracker_text};
use serde_json::Value;

fn pinned<'a>(
    tracker: &'a std::sync::OnceLock<Client>,
    space: &Space,
) -> Result<&'a Client, Fault> {
    let workspace = Workspace::repository(&space.root).map_err(|_| Fault::Unavailable)?;
    let current = Client::open(&workspace).map_err(|_| Fault::Unavailable)?;
    // A changed checkout or origin requires a new share across all sessions of this lease.
    let client = tracker.get_or_init(|| current.clone());
    if *client != current {
        return Err(Fault::Stale);
    }
    Ok(client)
}

pub(super) async fn browse(shared: &Shared, space: Space, payload: Value) -> Result<Value, Fault> {
    if shared.guest || !shared.access.read_issues() {
        return Err(Fault::Denied);
    }
    let query: Query = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if query.project_id != shared.project || query.project_id != space.id() {
        return Err(Fault::Denied);
    }
    if !query.valid() {
        return Err(Fault::Invalid);
    }
    let tracker = shared.tracker.clone();
    let engine = shared.engine.clone();
    shared
        .reads
        .perform(move |stop| {
            let client = pinned(&tracker, &space)?;
            if !engine.spaces().contains(&space) {
                return Err(Fault::Stale);
            }
            let root = space.root.to_str().ok_or(Fault::Unavailable)?;
            let clean = |input: &str, limit: usize| {
                let text = input.replace(root, "[project]");
                let mut output = clean_tracker_text(&text, limit);
                if text.len() > limit {
                    output.truncate(output.floor_char_boundary(limit - '…'.len_utf8()));
                    output.push('…');
                }
                output
            };
            let author = |name: Option<String>| name.map(|name| clean(&name, 320));
            let summary = |issue: Issue| Summary {
                number: issue.number,
                title: clean(&issue.title, 4096),
                state: issue.state,
                author: author(issue.author),
                comment_count: issue.comment_count,
            };
            let (items, more) = match query.request {
                Request::List { state, query: text } => {
                    let filter = Filter {
                        state,
                        query: text,
                        ..Default::default()
                    };
                    let page = client
                        .list(&filter, query.page, browse::PAGE_SIZE, stop)
                        .map_err(|_| Fault::Unavailable)?;
                    (
                        Items::List(page.issues.into_iter().map(summary).collect()),
                        page.more,
                    )
                }
                Request::Read { number } => {
                    let detail = client
                        .read_project_issue(number, query.page, stop)
                        .map_err(|_| Fault::Unavailable)?;
                    let comments = detail
                        .comments
                        .into_iter()
                        .map(|row| Comment {
                            author: author(row.author),
                            created_at: clean(&row.created_at, 60),
                            body: clean(&row.body, browse::COMMENT_LIMIT),
                        })
                        .collect();
                    (
                        Items::Read {
                            body: clean(&detail.issue.body, browse::BODY_LIMIT),
                            issue: summary(detail.issue),
                            comments,
                            comments_unavailable: detail.comments_unavailable,
                        },
                        detail.more,
                    )
                }
            };
            serde_json::to_value(Page {
                project_id: query.project_id,
                page: query.page,
                more: more && query.page < 10_000,
                items,
            })
            .map_err(|_| Fault::Unavailable)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Access;
    use async_io::block_on;
    use globe_engine::engine::Engine;
    use serde_json::json;

    #[test]
    fn connected_issues_reject_ungranted_cross_project_and_account_requests_before_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let space = Space {
            root: dir.path().canonicalize().unwrap(),
            name: "Example".into(),
            symbol: "E".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        };
        let engine = Engine::new(None);
        engine.set_spaces(vec![space.clone()]);
        let mut shared = Shared::new(
            engine.clone(),
            space.id(),
            Access {
                operate: true,
                files: true,
                git_write: true,
                ..Default::default()
            },
            0,
        );
        let ask = |shared: &Shared, payload| block_on(browse(shared, space.clone(), payload));
        let request =
            json!({"projectId":space.id(),"page":1,"request":{"kind":"read","number":17}});
        assert_eq!(ask(&shared, request.clone()), Err(Fault::Denied));
        shared.access.issues = true;
        let send = |shared: &Shared, payload| block_on(change(shared, space.clone(), payload));
        let write = json!({"action":"review","projectId":space.id(),"change":{"kind":"comment","number":17,"body":"More details"}});
        assert_eq!(send(&shared, write.clone()), Err(Fault::Denied));
        shared.access.edit_issues = true;
        shared.guest = true;
        assert_eq!(send(&shared, write.clone()), Err(Fault::Denied));
        shared.guest = false;
        let mut foreign = write.clone();
        foreign["projectId"] = json!("elsewhere");
        assert_eq!(send(&shared, foreign), Err(Fault::Denied));
        let mut invalid = write;
        invalid["cwd"] = json!("elsewhere");
        assert_eq!(send(&shared, invalid), Err(Fault::Invalid));
        assert_eq!(
            send(
                &shared,
                json!({"action":"publish","projectId":space.id(),"reviewId":uuid::Uuid::new_v4().to_string()})
            ),
            Err(Fault::Stale)
        );
        shared.access.edit_issues = false;
        shared.guest = true;
        assert_eq!(ask(&shared, request.clone()), Err(Fault::Denied));
        shared.guest = false;
        let mut other = request.clone();
        other["projectId"] = json!("other");
        assert_eq!(ask(&shared, other), Err(Fault::Denied));
        let mut invalid = request.clone();
        invalid["cwd"] = json!("/other");
        assert_eq!(ask(&shared, invalid), Err(Fault::Invalid));
        for kind in [
            json!({"kind":"list","query":"", "involvement":"assigned"}),
            json!({"kind":"list","query":"x".repeat(201)}),
            json!({"kind":"read","number":0}),
            json!({"kind":"read","number":7,"repository":"other/repo"}),
            json!({"kind":"comment","number":7,"body":"unexpected"}),
        ] {
            let mut payload = request.clone();
            payload["request"] = kind;
            assert_eq!(ask(&shared, payload), Err(Fault::Invalid));
        }
        engine.shutdown();
    }
}
