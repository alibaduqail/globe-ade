use super::*;

fn listing(glyph: &str, title: &'static str) -> Div {
    col().flex_1().child(heading(glyph, title)).child(rule())
}
fn item() -> Div {
    row()
        .gap(px(10.))
        .px(px(16.))
        .py(px(14.))
        .flex_shrink_0()
        .border_b_1()
        .border_color(rgb(LINE))
}

impl Ui<'_, '_> {
    fn more(&self, key: &'static str, shown: usize) -> Option<Div> {
        (shown == 60 && !self.team.toggles.contains(key)).then(|| {
            row().justify_center().p(px(12.)).child(self.button(
                "Show more",
                Act::Toggle(key.to_owned()),
                false,
            ))
        })
    }

    pub(super) fn dms(&self, id: u64) -> Div {
        let mut list = scroll("team-dms");
        for member in self.contacts() {
            let peer = member.id;
            let room = Room::Direct(peer);
            let mut summary = row()
                .gap(px(5.))
                .child(bold(member.name.clone(), 14., WHITE).flex_1());
            if let Some(post) = self.latest.get(&room) {
                summary = summary.child(small(self.team.timestamp(post.time)));
            }
            let preview = self
                .latest
                .get(&room)
                .map_or_else(|| "Start a conversation".into(), |p| self.preview(p));
            let mut snippet = row().child(line(preview, 13., DIM).flex_1());
            if let Some(n) = self.unread.get(&room) {
                snippet = snippet.child(count(*n))
            }
            list = list.child(
                self.hit(
                    item()
                        .when(peer == id, |d| d.bg(rgb(SELECT)))
                        .child(face(peer, 34.))
                        .child(col().flex_1().gap(px(3.)).child(summary).child(snippet)),
                    direct(peer),
                ),
            );
        }
        let header = heading("messages-square", "Direct messages")
            .child(space())
            .child(self.tool("square-pen", Act::Go(Page::Members)));
        let side = col()
            .w(px(if self.compact { 242. } else { 321. }))
            .flex_shrink_0()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(header)
            .child(rule())
            .child(list);
        let body = if id == 0 {
            let invite = self.view.admin()
                && !self
                    .view
                    .members
                    .iter()
                    .any(|m| m.active && m.id != self.view.me);
            let hint = if invite {
                "Invite someone to the team to start a conversation."
            } else {
                "Choose a teammate from the directory."
            };
            empty("messages-square", "Direct messages", hint).child(if invite {
                self.button("Invite people", Act::Open(Dialog::Invite), true)
            } else {
                self.button("Open directory", Act::Go(Page::Members), false)
            })
        } else {
            self.conversation(&Room::Direct(id), None)
        };
        row()
            .items_stretch()
            .flex_1()
            .min_h_0()
            .child(side)
            .child(body)
    }

    fn summary(&self, p: &Post, hint: String, selected: bool, act: Act) -> Stateful<Div> {
        let name = row()
            .gap(px(8.))
            .child(bold(self.name(p.author).to_owned(), 14.5, WHITE))
            .child(small(self.team.timestamp(p.time)));
        self.hit(
            item()
                .items_start()
                .when(selected, |d| d.bg(rgb(0x382609)))
                .child(face(p.author, 32.))
                .child(
                    col()
                        .flex_1()
                        .gap(px(3.))
                        .child(name)
                        .child(line(
                            self.preview(p),
                            14.,
                            if selected { WHITE } else { FG },
                        ))
                        .child(line(hint, 13., GRAY)),
                ),
            act,
        )
    }

    pub(super) fn activity(&self, selection: Option<u64>) -> Div {
        let mut filter = row().flex_shrink_0().gap(px(8.)).px(px(12.));
        for (i, (title, glyph)) in [
            ("All", "inbox"),
            ("DMs", "messages-square"),
            ("Mentions", "at-sign"),
            ("Threads", "message-circle"),
            ("Pull requests", "git-pull-request"),
        ]
        .into_iter()
        .enumerate()
        {
            filter = filter.child(self.tab(title, glyph, self.team.filter == i, Act::Filter(i)));
        }
        let mut list = scroll("team-activity").border_r_1().border_color(rgb(LINE));
        let mut shown = 0;
        for post in self
            .view
            .posts
            .iter()
            .rev()
            .filter(|p| p.author != self.view.me)
        {
            let dm = matches!(post.room, Room::Direct(_));
            let pull = matches!(post.room, Room::Pull(_));
            let mention =
                mentions::find(&post.body, &self.view.members).any(|(_, id)| id == self.view.me);
            let reply = post.reply.is_some();
            if ![true, dm, mention, reply, pull]
                .get(self.team.filter)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            if let Some(more) = self.more("older-activity", shown) {
                list = list.child(more);
                break;
            }
            let place = self.room_name(&post.room);
            let hint = if dm {
                "Direct message".to_string()
            } else if mention {
                format!("Mention in {place}")
            } else if reply {
                format!("Thread in {place}")
            } else {
                place
            };
            shown += 1;
            list = list.child(self.summary(
                post,
                hint,
                selection == Some(post.id),
                Act::Go(Page::Activity(Some(post.id))),
            ));
        }
        if shown == 0 {
            list = list.child(empty(
                "bell",
                "No activity yet",
                "New messages and project updates will appear here.",
            ))
        }
        let preview = match Page::Activity(selection).conversation(self.view) {
            Some((Room::Pull(n), _)) => self.pull(*n),
            Some((room, thread)) => self.conversation(room, thread),
            None => empty(
                "inbox",
                "Select an update",
                "Open a message to see its conversation.",
            ),
        };
        col()
            .flex_1()
            .child(heading("bell", "Activity"))
            .child(filter)
            .child(rule())
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(list)
                    .child(col().flex_1().flex_grow(1.5).child(preview)),
            )
    }

    pub(super) fn members(&self) -> Div {
        let admin = self.view.admin();
        let mut list = scroll("team-directory");
        for (role, label, hint) in [
            (
                Role::Admin,
                "Admins",
                "Manage access, review requests and use the project lead.",
            ),
            (
                Role::Contributor,
                "Contributors",
                "Open pull requests, request checks and talk to the team.",
            ),
        ] {
            let mut group = col()
                .flex_shrink_0()
                .pt(px(16.))
                .px(px(16.))
                .gap(px(3.))
                .child(bold(label, 16., WHITE))
                .child(text(hint, 13., DIM));
            for m in self
                .view
                .members
                .iter()
                .filter(|m| m.role == role && (m.active || m.pending))
            {
                let me = m.id == self.view.me;
                let mut entry = item()
                    .px_0()
                    .child(face(m.id, 34.))
                    .child(bold(m.name.clone(), 15., WHITE))
                    .when(me, |d| d.child(small("you")))
                    .when(m.pending, |d| d.child(pill("Invited", AMBER)))
                    .child(space());
                if m.active && !me {
                    entry = entry.child(self.button("Message", direct(m.id), false))
                }
                if admin && !me && m.id != 1 {
                    entry =
                        entry.child(self.button("Revoke", Act::Open(Dialog::Revoke(m.id)), false))
                }
                group = group.child(entry);
            }
            list = list.child(group);
        }
        let header = heading("contact-round", "Directory")
            .child(space())
            .when(admin, |d| {
                d.child(self.button("Invite people", Act::Open(Dialog::Invite), true))
            });
        col().flex_1().child(header).child(rule()).child(list)
    }

    pub(super) fn threads(&self) -> Div {
        let mut roots: Vec<_> = self
            .view
            .posts
            .iter()
            .filter_map(|p| Some((p, self.replies.get(&p.id)?.last()?)))
            .collect();
        roots.sort_by_key(|(_, latest)| std::cmp::Reverse(latest.id));
        let mut list = scroll("team-threads");
        if roots.is_empty() {
            list = list.child(empty(
                "messages-square",
                "No threads yet",
                "Reply to a message to start a thread.",
            ))
        }
        for (index, (root, latest)) in roots.into_iter().enumerate() {
            if let Some(more) = self.more("older-threads", index) {
                list = list.child(more);
                break;
            }
            let hint = format!(
                "{} · {} replied · {}",
                self.room_name(&root.room),
                self.name(latest.author),
                self.preview(latest)
            );
            list = list.child(self.summary(root, hint, false, self.destination(root)));
        }
        listing("messages-square", "Threads").child(list)
    }

    pub(super) fn files(&self) -> Div {
        let mut list = scroll("team-files");
        let mut found = false;
        for (index, (p, f)) in self
            .view
            .posts
            .iter()
            .rev()
            .filter_map(|p| Some((p, p.file.as_ref()?)))
            .enumerate()
        {
            if let Some(more) = self.more("older-files", index) {
                list = list.child(more);
                break;
            }
            found = true;
            let hint = format!(
                "{} · {} · {} bytes · {}",
                self.name(p.author),
                self.room_name(&p.room),
                f.size,
                self.team.timestamp(p.time)
            );
            let info = row()
                .flex_1()
                .gap(px(12.))
                .child(icon("file-text", 24., DIM))
                .child(
                    col()
                        .flex_1()
                        .gap(px(3.))
                        .child(bold(f.name.clone(), 14.5, WHITE))
                        .child(small(hint)),
                );
            list = list.child(
                item()
                    .child(self.hit(info, self.destination(p)))
                    .child(self.button("Download", Act::Download(p.id), false)),
            );
        }
        if !found {
            list = list.child(empty(
                "files",
                "No files yet",
                "Attach a file in a conversation to share it.",
            ))
        }
        listing("files", "Files").child(list)
    }

    pub(super) fn drafts(&self) -> Div {
        let mut list = scroll("team-drafts");
        let drafts = self.team.drafts(self.cx);
        if drafts.is_empty() {
            list = list.child(div().p(px(16.)).child(label("No unsent drafts.")))
        }
        for (page, body) in drafts {
            let name = match &page {
                Page::Room(room) => self.room_name(room),
                _ => "Thread reply".into(),
            };
            list = list.child(
                self.hit(
                    item().child(icon("pencil", 16., DIM)).child(
                        col()
                            .flex_1()
                            .child(bold(name, 14., WHITE))
                            .child(label(body)),
                    ),
                    Act::Go(page),
                ),
            );
        }
        list = list.child(heading("send", "Sent")).child(rule());
        for (index, p) in self
            .view
            .posts
            .iter()
            .rev()
            .filter(|p| p.author == self.view.me)
            .enumerate()
        {
            if let Some(more) = self.more("older-sent", index) {
                list = list.child(more);
                break;
            }
            list = list.child(self.summary(p, self.room_name(&p.room), false, self.destination(p)));
        }
        listing("send", "Drafts & sent").child(list)
    }

    pub(super) fn search(&self) -> Div {
        let query = self.team.query.trim().to_lowercase();
        let matches = |s: &str| s.to_lowercase().contains(&query);
        let mut list = scroll("team-search-results");
        let mut found = false;
        for m in self.contacts().into_iter().filter(|m| matches(&m.name)) {
            found = true;
            list = list.child(
                self.hit(
                    item()
                        .child(face(m.id, 28.))
                        .child(bold(m.name.clone(), 15., WHITE)),
                    direct(m.id),
                ),
            );
        }
        let channels = self
            .view
            .channels
            .iter()
            .map(|s| (Room::Channel(s.clone()), format!("#{s}")));
        let pulls = self.view.pulls.iter().map(|pr| {
            (
                Room::Pull(pr.number),
                format!("#pr-{} · {}", pr.number, pr.title),
            )
        });
        for (room, title) in channels.chain(pulls) {
            if matches(&title) {
                found = true;
                list = list.child(self.hit(item().child(bold(title, 15., WHITE)), page(room)))
            }
        }
        for (index, p) in self
            .view
            .posts
            .iter()
            .rev()
            .filter(|p| matches(&p.body) || p.file.as_ref().is_some_and(|f| matches(&f.name)))
            .enumerate()
        {
            if let Some(more) = self.more("older-search", index) {
                list = list.child(more);
                break;
            }
            found = true;
            list = list.child(self.summary(p, self.room_name(&p.room), false, self.destination(p)));
        }
        if !found {
            list = list.child(empty(
                "search",
                "No matches",
                "Try a name, a channel or a few words from a message.",
            ))
        }
        listing("search", "Search results").child(list)
    }
}
