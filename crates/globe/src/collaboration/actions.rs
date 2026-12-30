use super::*;
use base64::prelude::*;
use globe_core::git::github;
use std::io::{Read, Write};

enum Done {
    Connected(Option<Client>),
    Applied,
    Open(Page),
    Invite(String),
    Sent(String),
    File(String, String),
    Saved,
}

impl Team {
    pub(super) fn resume(&mut self, cx: &mut Context<Self>, w: &mut Window) {
        let Some(dir) = self.dir.clone() else {
            self.notice = Some("Globe couldn’t locate your configuration folder.".into());
            return;
        };
        let project = self.project.clone();
        self.work(w, cx, move || {
            Client::resume(&dir, &project).map(Done::Connected)
        });
    }

    fn work(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
        operation: impl FnOnce() -> Result<Done, String> + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = None;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = cx.background_spawn(async move { operation() }).await;
            let _ = this.update_in(cx, |team, w, cx| {
                team.busy = false;
                match result {
                    Err(err) => team.notice = Some(err),
                    Ok(done) => {
                        team.dismiss();
                        match done {
                            Done::Connected(client) => {
                                team.client = client;
                                team.view = None;
                                team.online = false;
                                team.drafts.clear();
                                team.history.clear();
                                team.toggles.clear();
                                team.outbox = Outbox::default();
                                team.runner = false;
                                team.draft = Self::editor(w, cx);
                                team.close_search(w, cx);
                                team.page = Page::Room(Room::Channel("general".into()));
                                team.scroll = ScrollHandle::new();
                                team.scroll.scroll_to_bottom();
                            }
                            Done::Invite(code) => {
                                team.invitation = Some(code);
                                team.dialog = Some(Dialog::Invitation);
                            }
                            Done::Sent(body) => {
                                if team.draft_text(cx) == body {
                                    team.draft = Self::editor(w, cx);
                                    team.update_placeholder(w, cx);
                                }
                                team.outbox = Outbox::default();
                                team.scroll.scroll_to_bottom();
                                team.draft.focus_handle(cx).focus(w, cx);
                            }
                            Done::File(name, contents) => {
                                team.outbox = Outbox {
                                    file: Some((name, contents)),
                                    pending: None,
                                };
                            }
                            Done::Saved => team.notice = Some("File saved.".into()),
                            Done::Open(page) => team.navigate(page, true, w, cx),
                            Done::Applied => {}
                        }
                    }
                }
                team.sync(w, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.syncing || self.dialog.is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let since = self.view.as_ref().map(|v| v.revision);
        if client.hosting() && self.last_check.elapsed() >= Duration::from_secs(60) {
            self.last_check = Instant::now();
            if let Some(view) = &self.view {
                let open = view
                    .pulls
                    .iter()
                    .filter(|p| matches!(p.status.as_str(), "Open" | "Draft"))
                    .collect::<Vec<_>>();
                if !open.is_empty() {
                    let n = open[self.pull_cursor % open.len()].number;
                    self.pull_cursor = self.pull_cursor.wrapping_add(1);
                    let observer = client.clone();
                    cx.background_spawn(async move {
                        let _ = observer.track(n);
                    })
                    .detach();
                }
            }
        }
        self.read_visible(w, cx);
        self.syncing = true;
        let profile = self.draft.entity_id();
        cx.spawn_in(w, async move |this, cx| {
            let snapshot = cx.background_spawn(async move { client.sync(since) }).await;
            let _ = this.update_in(cx, |team, w, cx| {
                team.syncing = false;
                if team.busy || team.dialog.is_some() || team.client.is_none() {
                    return;
                }
                if team.draft.entity_id() != profile {
                    team.sync(w, cx);
                    return;
                }
                match snapshot {
                    Ok((None, runner)) if team.online && team.runner == runner => return,
                    Ok((view, runner)) => {
                        if !team.online {
                            team.notice = None;
                        }
                        team.runner = runner;
                        team.online = true;
                        if let Some(view) = view {
                            if team.view.is_none()
                                || team.scroll.offset().y + team.scroll.max_offset().y < px(5.)
                            {
                                team.scroll.scroll_to_bottom();
                            }
                            match &mut team.view {
                                Some(current) => current.reconcile(view),
                                None => team.view = Some(view),
                            }
                            team.update_placeholder(w, cx);
                            team.read_visible(w, cx);
                        }
                    }
                    Err(error) => {
                        if !team.online && team.notice.as_ref() == Some(&error) {
                            return;
                        }
                        team.notice = Some(error);
                        team.online = false;
                        team.view = None;
                        team.runner = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn read_visible(&self, w: &Window, cx: &App) {
        if self.searching || !w.is_window_active() || self.dialog.is_some() {
            return;
        }
        if self.scroll.max_offset().y + self.scroll.offset().y > px(5.) {
            return;
        }
        let (Some(v), Some(client)) = (&self.view, &self.client) else {
            return;
        };
        let Some(command) = self.page.read_command(v) else {
            return;
        };
        let client = client.clone();
        cx.background_spawn(async move {
            let _ = client.send(command);
        })
        .detach();
    }

    pub(super) fn press(&mut self, act: Act, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.notice = None;
        let client = self.client.clone();
        match act {
            Act::Go(page) => {
                self.dismiss();
                self.navigate(page, true, w, cx)
            }
            Act::Open(dialog) => self.open_dialog(dialog, w, cx),
            Act::Back => {
                if self.searching {
                    self.close_search(w, cx)
                } else if let Some(page) = self.history.pop() {
                    self.navigate(page, false, w, cx)
                }
            }
            Act::Close => self.dismiss(),
            Act::Confirm | Act::Decline => {
                if let Err(err) = self.confirm(act == Act::Confirm, w, cx) {
                    self.notice = Some(err)
                }
            }
            Act::CopyCode | Act::CopyPath => {
                let text = if act == Act::CopyCode {
                    self.invitation.clone()
                } else {
                    client.map(|c| c.endpoint().display().to_string())
                };
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.copied = true;
                }
            }
            Act::Retry => {
                if self.client.is_some() {
                    self.sync(w, cx)
                } else {
                    self.resume(cx, w)
                }
            }
            Act::Dismiss => {}
            Act::Search => {
                if self.searching {
                    self.close_search(w, cx)
                } else {
                    self.searching = true;
                    self.search_box.focus_handle(cx).focus(w, cx);
                }
            }
            Act::Filter(filter) => {
                self.filter = filter;
                self.navigate(Page::Activity(None), false, w, cx);
            }
            Act::Toggle(key) => {
                if !self.toggles.remove(&key) {
                    self.toggles.insert(key);
                }
            }
            Act::Refresh(n) => {
                if let Some(client) = client {
                    self.work(w, cx, move || {
                        client.track(n)?;
                        Ok(Done::Applied)
                    });
                }
            }
            Act::AskLead(n) => {
                if self.runner && self.view.as_ref().is_some_and(View::admin) {
                    self.navigate(Page::Room(Room::Lead), true, w, cx);
                    if self.draft_text(cx).trim().is_empty() {
                        self.draft.update(cx, |d, cx| {
                            d.set_value(
                                format!("Please review PR #{n} and report any blockers."),
                                w,
                                cx,
                            )
                        });
                    } else {
                        self.notice = Some(format!(
                            "You have an unsent prompt. Mention PR #{n} to include it."
                        ));
                    }
                    self.draft.focus_handle(cx).focus(w, cx);
                }
            }
            Act::Link(n) => {
                if let Some(repo) = self.view.as_ref().and_then(|v| v.repo.as_deref())
                    && repo.split('/').count() == 2
                    && repo
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/_-.".contains(&c))
                {
                    cx.open_url(&format!("https://github.com/{repo}/pull/{n}"));
                }
            }
            Act::React(post, emoji) => {
                if let Some(client) = client {
                    self.work(w, cx, move || {
                        client.send(Command::React { post, emoji })?;
                        Ok(Done::Applied)
                    });
                }
            }
            Act::Insert(s) => {
                self.toggles.remove("emoji");
                self.toggles.remove("mention");
                self.draft.update(cx, |d, cx| d.insert(s, w, cx));
                self.draft.focus_handle(cx).focus(w, cx);
            }
            Act::ClearFile => self.outbox = Outbox::default(),
            Act::Attach => self.attach(w, cx),
            Act::Download(id) => self.download(id, w, cx),
            Act::Send => {
                if self.runner
                    && matches!(
                        self.view.as_ref().and_then(|v| self.destination(v)),
                        Some((Room::Lead, _))
                    )
                {
                    self.open_dialog(Dialog::Prompt, w, cx);
                } else {
                    self.send(w, cx);
                }
            }
        }
        cx.notify();
    }

    fn send(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let (Some(client), Some((room, reply))) = (
            self.client.clone(),
            self.view.as_ref().and_then(|v| self.destination(v)),
        ) else {
            return;
        };
        let body = self.draft_text(cx);
        if body.trim().is_empty() && self.outbox.file.is_none() {
            return;
        }
        let post = self.outbox.post(room, reply, &body);
        self.work(w, cx, move || {
            client.send(post)?;
            Ok(Done::Sent(body))
        });
    }

    fn confirm(
        &mut self,
        approve: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(dialog) = self.dialog.clone() else {
            return Ok(());
        };
        let field = |n: usize| {
            self.fields
                .get(n)
                .map(|f| f.read(cx).value().trim().to_owned())
                .filter(|s| !s.is_empty())
                .ok_or("Fill in all required fields.")
        };
        let dir = self.dir.clone().ok_or("Cannot find your Globe profile.")?;
        let project = self.project.clone();
        match dialog {
            Dialog::Host => {
                let (name, owner) = (field(0)?, field(1)?);
                let (repo, lead) = (
                    self.toggles.contains("github"),
                    self.toggles.contains("runner"),
                );
                self.work(w, cx, move || {
                    Client::create(&dir, &project, &name, &owner, repo, lead)
                        .map(|c| Done::Connected(Some(c)))
                });
                return Ok(());
            }
            Dialog::Join => {
                let (path, code) = (field(0)?, field(1)?);
                self.work(w, cx, move || {
                    Client::join(&dir, Path::new(&path), &code).map(|c| Done::Connected(Some(c)))
                });
                return Ok(());
            }
            Dialog::Prompt => {
                self.send(w, cx);
                return Ok(());
            }
            _ => {}
        }
        let client = self.client.clone().ok_or("Reconnect to the team first.")?;
        if dialog == Dialog::Disconnect {
            self.work(w, cx, move || {
                client.disconnect(&dir)?;
                Ok(Done::Connected(None))
            });
            return Ok(());
        }
        let v = self.view.as_ref().ok_or("Reconnect to the team first.")?;
        let repo = || v.repo.clone().ok_or("GitHub sharing is off for this team.");
        let pull = |n| {
            v.pulls
                .iter()
                .find(|p| p.number == n)
                .cloned()
                .ok_or("Refresh the pull request.")
        };
        match dialog {
            Dialog::Invite => {
                let name = field(0)?;
                let role = if self.toggles.contains("admin") {
                    Role::Admin
                } else {
                    Role::Contributor
                };
                self.work(w, cx, move || {
                    client
                        .send(Command::Invite { name, role })?
                        .map(Done::Invite)
                        .ok_or("No invitation was issued.".into())
                });
            }
            Dialog::Revoke(member) => self.work(w, cx, move || {
                client.send(Command::Revoke { member })?;
                Ok(Done::Applied)
            }),
            Dialog::Channel => {
                let name = field(0)?.trim_start_matches('#').to_ascii_lowercase();
                self.work(w, cx, move || {
                    client.send(Command::CreateChannel { name: name.clone() })?;
                    Ok(Done::Open(Page::Room(Room::Channel(name))))
                });
            }
            Dialog::Track => {
                let n = field(0)?
                    .trim_start_matches('#')
                    .parse()
                    .map_err(|_| "Enter a pull request number.")?;
                self.work(w, cx, move || {
                    client.track(n)?;
                    Ok(Done::Open(Page::Room(Room::Pull(n))))
                });
            }
            Dialog::CreatePr => {
                let (title, base, body, repo) =
                    (field(0)?, field(1)?, field(2).unwrap_or_default(), repo()?);
                self.work(w, cx, move || {
                    let n = github::team::create(&project, &repo, &base, &title, &body)?;
                    client.track(n).map_err(|_| {
                        format!(
                            "PR #{n} was created on GitHub. Use Track PR to add it to this team."
                        )
                    })?;
                    Ok(Done::Open(Page::Room(Room::Pull(n))))
                });
            }
            Dialog::Request(number) => {
                let head = pull(number)?.head;
                self.work(w, cx, move || {
                    client.send(Command::Request { number, head })?;
                    Ok(Done::Applied)
                });
            }
            Dialog::Review(id) => {
                let run = v
                    .runs
                    .iter()
                    .find(|run| run.id == id)
                    .cloned()
                    .ok_or("The request expired.")?;
                let repo = repo()?;
                self.work(w, cx, move || {
                    if approve {
                        client.approve(&project, id, &repo, run.number, &run.head)?;
                    } else {
                        client.send(Command::Decide {
                            run: id,
                            approve: false,
                        })?;
                    }
                    Ok(Done::Applied)
                });
            }
            Dialog::Merge(n) => {
                let p = pull(n)?;
                let repo = repo()?;
                self.work(w, cx, move || {
                    client.merge(&project, &repo, n, &p.head, &p.base)?;
                    Ok(Done::Applied)
                });
            }
            _ => self.dismiss(),
        }
        Ok(())
    }

    fn attach(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.runner
            && matches!(
                self.view.as_ref().and_then(|v| self.destination(v)),
                Some((Room::Lead, _))
            )
        {
            self.notice = Some("The project lead accepts text only.".into());
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Attach file".into()),
        });
        let draft = self.draft.entity_id();
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |s, w, cx| {
                    if s.draft.entity_id() == draft {
                        s.work(w, cx, move || read_attachment(&path));
                    }
                });
            }
        })
        .detach();
    }

    fn download(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(file) = self
            .view
            .as_ref()
            .and_then(|v| v.posts.iter().find(|p| p.id == id)?.file.as_ref())
        else {
            return;
        };
        let name = if file.name.contains(['/', ':', '\\']) || file.name.starts_with('.') {
            "attachment"
        } else {
            &file.name
        };
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some(name));
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(path))) = picked.await {
                let _ = this.update_in(cx, |team, w, cx| {
                    team.work(w, cx, move || {
                        let (_, data) = client.fetch(id)?;
                        let bytes = BASE64_STANDARD
                            .decode(data)
                            .map_err(|_| "The attachment is damaged.")?;
                        let file = globe_engine::saved_file::prepare(
                            path.parent().ok_or("Choose a destination folder.")?,
                            |out| out.write_all(&bytes),
                        )
                        .map_err(|e| e.to_string())?;
                        file.persist_noclobber(path)
                            .map_err(|_| "Choose an unused filename in a writable folder.")?;
                        Ok(Done::Saved)
                    })
                });
            }
        })
        .detach();
    }
}

fn read_attachment(path: &Path) -> Result<Done, String> {
    const MAX: u64 = 4 << 20;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Choose a file with a plain filename.")?;
    let error = "Choose a regular file up to 4 MiB.";
    if !path.is_file() {
        return Err(error.into());
    }
    let file = std::fs::File::open(path).map_err(|_| "Cannot read that file.")?;
    let m = file.metadata().map_err(|_| error)?;
    if !m.is_file() || m.len() > MAX {
        return Err(error.into());
    }
    let mut bytes = vec![];
    file.take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| error)?;
    if bytes.len() as u64 > MAX {
        return Err(error.into());
    }
    Ok(Done::File(name.to_string(), BASE64_STANDARD.encode(bytes)))
}
