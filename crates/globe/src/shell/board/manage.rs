use super::Board;
use crate::{
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_engine::{
    accounts::Provider,
    board::{By, Fact, Seat, State, Team},
};
use gpui::{prelude::*, *};
use std::io::{self, ErrorKind};

fn recipient(seat: &Seat) -> String {
    let provider = match seat.model.provider {
        Provider::Claude => "Anthropic",
        Provider::Codex => seat.model.backend.as_deref().unwrap_or("OpenAI"),
        Provider::Acp => "unsupported provider",
    };
    format!("{} ({provider})", seat.label())
}

pub(in crate::shell) fn recipients(team: &Team) -> String {
    std::iter::once(&team.main)
        .chain(&team.seats)
        .map(recipient)
        .collect::<Vec<_>>()
        .join(", ")
}

fn visible_history(state: &State) -> serde_json::Value {
    let posts: Vec<_> = state
        .posts
        .iter()
        .filter(|(_, post)| !post.removed)
        .filter_map(|(seq, post)| {
            // A task start is visible, but the carried entry also has a private chat ID.
            let message = match post.fact {
                Fact::Carried { .. } | Fact::CloudTook { .. } => {
                    serde_json::json!({"fact": "started"})
                }
                // Project history includes the assignment, not the connection identifier.
                Fact::Assigned {
                    ref seat,
                    ref name,
                    ref title,
                    ref text,
                    ..
                } => serde_json::json!({
                    "fact": "assigned", "seat": seat, "name": name, "title": title, "text": text,
                }),
                Fact::CloudDelayed { .. }
                | Fact::Posted { .. }
                | Fact::Asked { .. }
                | Fact::Answered { .. }
                | Fact::Moved { .. }
                | Fact::Ended { .. }
                | Fact::Refused { .. }
                | Fact::Paused { .. } => serde_json::json!(post.fact),
                _ => return None,
            };
            let by = match post.by {
                By::Globe => serde_json::json!("globe"),
                by => serde_json::json!(by),
            };
            let author = post
                .seat
                .as_deref()
                .map(|seat| {
                    serde_json::json!({
                        "name": seat.label(),
                        "model": seat.model.id,
                        "provider": seat.model.provider,
                    })
                })
                .or_else(|| {
                    let By::Task(task) = post.by else { return None };
                    let cloud = state.tasks.get(&task)?.cloud.as_ref()?;
                    Some(serde_json::json!({"name": cloud.label(), "provider": cloud.maker.word()}))
                });
            Some(serde_json::json!({
                "number": seq, "at_ms": post.at_ms,
                "by": by, "author": author,
                "task": post.task, "message": message,
                "seen": post.marks.seen, "reactions": post.marks.reactions,
                "pinned": post.marks.pinned,
            }))
        })
        .collect();
    let tasks: Vec<_> = state
        .tasks
        .iter()
        .map(|(id, task)| {
            serde_json::json!({
                "number": id, "title": task.title, "assignment": task.text,
                "worker": task.name, "state": task.state,
            })
        })
        .collect();
    serde_json::json!({"posts": posts, "tasks": tasks})
}

fn write_export(path: &std::path::Path, history: &serde_json::Value) -> io::Result<()> {
    let folder = path.parent().ok_or(ErrorKind::InvalidInput)?;
    let file = crate::saved_file::prepare(folder, |writer| {
        serde_json::to_writer_pretty(writer, history)?;
        Ok(())
    })?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}

impl Board {
    fn export(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.state() else {
            return;
        };
        let history = visible_history(state);
        let directory = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let result = cx.prompt_for_new_path(&directory, Some("message-board.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = result.await else {
                return;
            };
            let saved = cx
                .background_spawn(async move { write_export(&path, &history) })
                .await;
            let _ = this.update(cx, |board, cx| {
                board.notice = Some(match saved {
                    Ok(()) => "Exported visible posts and tasks.".into(),
                    Err(why) => format!("Couldn’t export the board. Choose a new filename. {why}"),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

pub(in crate::shell) fn manage(board: &Entity<Board>, cx: &App) -> Div {
    let data = board.read(cx);
    let Some(state) = data.state() else {
        return div();
    };
    let exporting = board.clone();
    let help = "Export visible posts and tasks to JSON. Clearing removes local board history \
                and task drafts. Project memory, agent chats, worktrees, relay and provider copies can remain.";
    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .pt(px(8.))
        .text_size(px(13.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child("Board history"),
        )
        .child(div().text_color(ui::MUTED).child(help))
        .children(data.notice.clone());
    if let Some(last) = data.confirm_clear {
        let (confirm, cancel) = (board.clone(), board.clone());
        section = section
            .child(
                div()
                    .text_color(ui::WARNING)
                    .child("Permanently clear this project’s board?"),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(button("cancel-clear", "Cancel").acts_on(Fixed).on_click(
                        move |_, _, cx| {
                            cancel.update(cx, |board, cx| {
                                board.confirm_clear = None;
                                cx.notify();
                            })
                        },
                    ))
                    .child(
                        button("confirm-clear", "Clear history")
                            .danger()
                            .acts_on(Serial(last as usize))
                            .on_click(move |last, _, cx| {
                                confirm.update(cx, |board, cx| {
                                    board.confirm_clear = None;
                                    board.clear(last.0 as u64);
                                    cx.notify();
                                })
                            }),
                    ),
            );
    } else {
        let last = state.last;
        let busy = !data.online()
            || !state.running.is_empty()
            || state.tasks.values().any(|task| task.state.open())
            || !data.sent.is_empty();
        let clearing = board.clone();
        section = section.child(
            div()
                .flex()
                .gap(px(8.))
                .child(
                    button("export-board", "Export history")
                        .acts_on(Fixed)
                        .on_click(move |_, _, cx| {
                            exporting.update(cx, |board, cx| board.export(cx))
                        }),
                )
                .child(
                    button("clear-board", "Clear history…")
                        .danger()
                        .when(busy, |b| {
                            b.off("Wait for the host and close open tasks first")
                        })
                        .acts_on(Serial(last as usize))
                        .on_click(move |last, _, cx| {
                            clearing.update(cx, |board, cx| {
                                board.confirm_clear = Some(last.0 as u64);
                                cx.notify();
                            })
                        }),
                ),
        );
    }
    section
}

#[cfg(test)]
mod tests {
    use super::{visible_history, write_export};
    use crate::shell::board::tests::script::{Script, posted};
    use globe_engine::board::{By, CloudSeat, Fact, Maker, TaskId};
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn an_export_includes_cloud_assignments_without_connection_ids_or_transport_state() {
        let mut script = Script::new("local".into());
        let seat = CloudSeat {
            assistant: "AAAAAAAAAAAAAAAAAAAAAA".into(),
            maker: Maker::Chatgpt,
            name: "chatgpt-research".into(),
            title: "Research".into(),
        };
        let id = TaskId(script.add(
            By::Main,
            Fact::Assigned {
                seat: seat.name.clone(),
                name: seat.name.clone(),
                cloud: Some(seat.clone()),
                title: "Public guide".into(),
                text: "Review examples".into(),
            },
        ));
        script.add(By::Globe, Fact::CloudTook { task: id });
        script.add(
            By::Globe,
            Fact::CloudCarried {
                entry: id.0,
                sequence: 99,
            },
        );
        script.add_as(
            &format!("cloud-{}-1", seat.assistant),
            By::Task(id),
            Fact::Posted {
                task: Some(id),
                text: "Here are the results.".into(),
                reply: None,
                needs_user: false,
            },
        );
        let export = visible_history(&script.state);
        assert_eq!(export["posts"][1]["author"]["name"], "ChatGPT dot Research");
        let message = &export["posts"][0]["message"];
        assert_eq!(message["fact"], "assigned");
        assert_eq!(message["text"], "Review examples");
        assert_eq!(message["seat"], seat.name);
        assert!(message.get("cloud").is_none());
        let json = export.to_string();
        assert!(!json.contains(&seat.assistant));
        assert!(!json.contains("sequence"));
    }

    #[test]
    fn an_export_contains_only_visible_board_history_and_never_replaces_a_file() {
        let mut script = Script::new("local".into());
        script.memory = "private notes".into();
        let post = script.add(By::User, posted("deleted post", false));
        script.add(By::User, Fact::Removed { post });
        let task = script.assign("builder", "Visible task");
        script.start(task, "private thread id");
        script.add(By::User, posted("Visible request", false));
        let history = visible_history(&script.state);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        write_export(&path, &history).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("Visible request") && saved.contains("Visible task"));
        assert!(saved.contains("started") && saved.contains("globe"));
        for omitted in ["deleted post", "private thread id", "private notes"] {
            assert!(!saved.contains(omitted), "export included {omitted}");
        }
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(write_export(&path, &serde_json::json!({})).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), saved);
    }
}
