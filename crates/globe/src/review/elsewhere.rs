//! Reads changes by their opaque ids. Remote files never become local Git facts.
use super::*;
use globe_engine::engine::changes::{Answer, ChangeList, ChangedFile, Error, ErrorCode};

pub(super) const PARTIAL: &str = "This is only the first part. The rest is too long to show here.";

impl Review {
    pub(super) fn refresh_elsewhere(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Source::There(thread, computer) = &self.source else {
            return;
        };
        let (thread, name) = (thread.clone(), computer.read(cx).name.clone());
        let previous = self.snapshot.as_ref().and_then(|snapshot| {
            let Files::There(list) = &snapshot.files else {
                return None;
            };
            list.files.get(snapshot.index?).cloned()
        });
        let words = self.words(cx);
        self.reading = None;
        self.notice = None;
        self.set_phase(Phase::Reading, cx);
        let asked = self.revision;
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let list: ChangeList = answer(thread.list_changes()).await.map_err(|why| {
                    says(why, &name, &format!("{name} no longer has this thread."))
                })?;
                let index = previous.as_ref().and_then(|previous| {
                    list.files
                        .iter()
                        .position(|file| file.id == previous.id)
                        .or_else(|| {
                            list.files.iter().position(|file| {
                                file.path == previous.path && file.area == previous.area
                            })
                        })
                });
                let matches = |file: &ChangedFile| matches_path(Path::new(&file.path), &words);
                let index = index
                    .filter(|&index| matches(&list.files[index]))
                    .or_else(|| list.files.iter().position(matches));
                let body = match index.and_then(|index| list.files.get(index)) {
                    Some(file) => remote_body(&thread, file, &name, cx.background_executor()).await,
                    None => Body::Patch(Patch::default()),
                };
                Ok::<_, String>(Snapshot {
                    files: Files::There(Arc::new(list)),
                    unmerged: false,
                    around: None,
                    index,
                    body,
                })
            }
            .await;
            let _ = this.update(cx, |review, cx| {
                if asked != review.revision {
                    return;
                }
                match result {
                    Ok(snapshot) => review.show(snapshot, cx),
                    Err(error) => review.notice = Some(Err(error)),
                }
                review.set_phase(Phase::Ready, cx);
            });
        })
        .detach();
    }

    pub(super) fn select_elsewhere(&mut self, index: usize, cx: &mut Context<Self>) {
        let Source::There(thread, computer) = &self.source else {
            return;
        };
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let Files::There(list) = &snapshot.files else {
            return;
        };
        let Some(file) = list.files.get(index).cloned() else {
            return;
        };
        let name = computer.read(cx).name.clone();
        let thread = thread.clone();
        snapshot.index = Some(index);
        snapshot.body = Body::Reading;
        self.lines.reset(0);
        self.set_phase(Phase::Ready, cx);
        self.reveal();
        let asked = self.revision;
        self.reading = Some(cx.spawn(async move |this, cx| {
            let body = remote_body(&thread, &file, &name, cx.background_executor()).await;
            let _ = this.update(cx, |review, cx| {
                if asked != review.revision {
                    return;
                }
                review.reading = None;
                if let Some(snapshot) = &mut review.snapshot {
                    let line = px(LINE * text_size::scale(cx));
                    review.lines.reset_with_uniform_height(body.rows(), line);
                    snapshot.body = body;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn follow_computer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Source::There(_, computer) = &self.source else {
            return;
        };
        let missing = self
            .snapshot
            .as_ref()
            .is_none_or(|s| matches!(s.body, Body::Failed(_)))
            || matches!(self.notice, Some(Err(_)));
        if missing && matches!(self.phase, Phase::Ready) && computer.read(cx).is_reached() {
            self.refresh_elsewhere(window, cx);
        }
        cx.notify();
    }
}

async fn remote_body(
    thread: &ThreadHandle,
    file: &ChangedFile,
    computer: &str,
    background: &BackgroundExecutor,
) -> Body {
    match answer(thread.read_change(file.id.clone())).await {
        Ok(diff) if diff.binary => {
            Body::Note("This is a binary file. It has no text to show.".into())
        }
        Ok(diff) => {
            let path = file.path.clone();
            // The colours of a long one take a while.
            let read =
                async move { (Patch::new(Path::new(&path), &visible(&diff.diff)), diff.cut) };
            let (patch, cut) = background.spawn(read).await;
            if cut {
                Body::Partial(patch)
            } else {
                Body::Patch(patch)
            }
        }
        Err(why) => Body::Failed(says(
            why,
            computer,
            "This change is gone or has changed. Refresh to see the new list.",
        )),
    }
}

async fn answer<T>(answer: Answer<T>) -> Result<T, Option<Error>> {
    answer.recv().await.map_err(|_| None)?.map_err(Some)
}

fn says(why: Option<Error>, computer: &str, gone: &str) -> String {
    let Some(why) = why else {
        return format!("{computer} can’t be reached.");
    };
    match why.code {
        ErrorCode::NotFound => gone.into(),
        ErrorCode::Busy => format!("{computer} is busy with other changes. Try again in a moment."),
        ErrorCode::UnknownOperation => format!("Update Globe on {computer} to show changes."),
        _ => visible(&why.message).into_owned(),
    }
}
