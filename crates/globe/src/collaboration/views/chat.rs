use super::*;

const REACTIONS: [&str; 5] = ["👍", "👀", "🎉", "✅", "❤️"];

fn body(text: &str, members: &[Member], me: u64) -> Div {
    let marks = mentions::find(text, members).map(|(region, id)| {
        let (fg, bg) = if id == me {
            (AMBER, 0x49350a)
        } else {
            (LINK, TINT)
        };
        (
            region,
            HighlightStyle {
                color: Some(rgb(fg).into()),
                background_color: Some(rgb(bg).into()),
                ..Default::default()
            },
        )
    });
    div()
        .text_size(px(15.))
        .line_height(px(21.))
        .text_color(rgb(FG))
        .child(StyledText::new(text.to_owned()).with_highlights(marks))
}

fn date(title: String) -> Div {
    row()
        .flex_shrink_0()
        .py(px(8.))
        .child(space().h(px(1.)).bg(rgb(LINE)))
        .child(
            row()
                .px(px(14.))
                .h(px(29.))
                .rounded_full()
                .border_1()
                .border_color(rgb(SELECT))
                .child(bold(title, 13., WHITE)),
        )
        .child(space().h(px(1.)).bg(rgb(LINE)))
}

impl Ui<'_, '_> {
    pub(super) fn chat_header(&self, room: &Room) -> Div {
        let h = row().h(px(50.)).flex_shrink_0().px(px(17.)).gap(px(8.));
        let h = match room {
            Room::Direct(i) => h
                .child(face(*i, 26.))
                .child(bold(self.name(*i).to_owned(), 18., WHITE))
                .child(icon("lock", 14., GRAY)),
            Room::Channel(n) => h
                .child(icon("hash", 19., DIM))
                .child(bold(n.clone(), 18., WHITE)),
            Room::Pull(n) => h
                .child(icon("hash", 19., DIM))
                .child(bold(format!("pr-{n}"), 18., WHITE))
                .child(icon("lock", 15., DIM))
                .child(small("Read-only")),
            Room::Lead => h
                .child(icon("globe", 20., FG))
                .child(bold("Project lead", 18., WHITE))
                .child(icon("lock", 14., GRAY)),
        };
        h.child(space())
            .when(matches!(room, Room::Channel(_)), |d| d.child(self.people()))
            .child(self.tool("search", Act::Search))
    }
    pub(super) fn conversation(&self, room: &Room, focus: Option<u64>) -> Div {
        let mut d = col().flex_1().child(self.chat_header(room));
        if matches!(room, Room::Channel(_) | Room::Direct(_)) && focus.is_none() {
            d = d.child(
                row()
                    .flex_shrink_0()
                    .px(px(14.))
                    .gap(px(6.))
                    .child(self.tab("Messages", "message-circle", true, page(room.clone())))
                    .child(self.tab("Files", "files", false, Act::Go(Page::Files)))
                    .when(matches!(room, Room::Channel(_)), |d| {
                        d.child(self.tab(
                            "Pull requests",
                            "git-pull-request",
                            false,
                            Act::Go(Page::Pulls),
                        ))
                    }),
            )
        }
        d = d.child(rule());
        if let Room::Direct(id) = room {
            let active = self.view.member(*id).is_some_and(|v| v.active);
            let hint = if active {
                "Direct message between you and this teammate."
            } else {
                "This teammate no longer has access."
            };
            d = d.child(
                row()
                    .gap(px(7.))
                    .py(px(12.))
                    .px(px(18.))
                    .child(icon("lock", 14., GRAY))
                    .child(text(hint, 13., DIM)),
            );
        }
        d.child(self.messages(room, focus)).child(self.composer())
    }

    pub(super) fn thread(&self, id: u64) -> Div {
        let Some(p) = self.view.posts.iter().find(|p| p.id == id) else {
            return col()
                .flex_1()
                .child(empty(
                    "messages-square",
                    "Thread unavailable",
                    "The original message is no longer available.",
                ))
                .child(self.button("Back", Act::Back, false));
        };
        col()
            .flex_1()
            .child(
                heading("messages-square", "Thread")
                    .child(self.hit(
                        line(self.room_name(&p.room), 14., LINK),
                        page(p.room.clone()),
                    ))
                    .child(space())
                    .child(self.tool("x", Act::Back)),
            )
            .child(rule())
            .child(self.messages(&p.room, Some(p.reply.unwrap_or(p.id))))
            .child(self.composer())
    }

    pub(super) fn messages(&self, room: &Room, focus: Option<u64>) -> Stateful<Div> {
        let all = self
            .view
            .posts
            .iter()
            .filter(|p| &p.room == room && p.in_conversation(focus));
        let id = match room {
            Room::Direct(n) => format!("direct-{n}"),
            Room::Channel(s) => format!("channel-{s}"),
            Room::Lead => "lead".into(),
            Room::Pull(n) => format!("pr-{n}"),
        };
        let more = format!("history-{id}-{focus:?}");
        let limit = if self.team.toggles.contains(&more) {
            usize::MAX
        } else {
            60
        };
        let mut posts = all.rev().take(limit.saturating_add(1)).collect::<Vec<_>>();
        let mut rows = col().flex_shrink_0().pb(px(12.));
        if posts.len() > limit {
            posts.pop();
            if let Some(id) = focus
                && let Some(root) = self.view.posts.iter().find(|p| p.id == id)
            {
                posts.push(root);
            }
            rows = rows.child(row().py(px(12.)).justify_center().child(self.button(
                "Show earlier messages",
                Act::Toggle(more),
                false,
            )));
        }
        let mut list = scroll("team-messages").track_scroll(&self.team.scroll);
        if posts.is_empty() {
            let (title, hint) = match room {
                Room::Direct(_) => (
                    "Start a conversation",
                    "Messages here stay out of agent conversations.",
                ),
                Room::Lead => (
                    "No messages yet",
                    "Only admins can take part in this conversation.",
                ),
                Room::Pull(_) => (
                    "No updates yet",
                    "Refresh this pull request to check for changes.",
                ),
                Room::Channel(_) => ("No messages yet", "Start the conversation below."),
            };
            return list.child(empty("message-circle", title, hint));
        }
        let zone = jiff::tz::TimeZone::system();
        let today = jiff::Timestamp::now().to_zoned(zone.clone()).date();
        let mut prior = None;
        let mut day = None;
        for post in posts.into_iter().rev() {
            let at = jiff::Timestamp::from_second(post.time)
                .unwrap_or_default()
                .to_zoned(zone.clone());
            let current = at.date();
            if day != Some(current) {
                day = Some(current);
                prior = None;
                rows = rows.child(date(if current == today {
                    "Today".into()
                } else {
                    at.strftime("%A, %b %-d, %Y").to_string()
                }))
            }
            let joined = prior.is_some_and(|p: &Post| {
                p.author == post.author && p.time.abs_diff(post.time) < 300 && focus != Some(p.id)
            });
            rows = rows.child(self.post(
                post,
                joined,
                focus.is_none(),
                at.strftime("%-I:%M %p").to_string(),
            ));
            if Some(post.id) == focus {
                rows = rows.child(div().px(px(18.)).py(px(8.)).child(rule()))
            }
            prior = Some(post);
        }
        list = list.child(rows);
        list
    }

    fn post(&self, p: &Post, joined: bool, thread: bool, time: String) -> Div {
        let system = p.author == 0;
        let mut content = col().flex_1().gap(px(3.));
        if !joined {
            let title = if system && p.room == Room::Lead {
                "Project lead"
            } else {
                self.name(p.author)
            };
            content = content.child(
                row()
                    .gap(px(8.))
                    .child(bold(title.to_owned(), 15.5, WHITE))
                    .when(system, |d| d.child(pill("APP", DIM)))
                    .child(small(time)),
            );
        }
        if !p.body.is_empty() {
            content = content.child(body(&p.body, &self.view.members, self.view.me));
            if !system
                && let Some(pr) = mentions::pulls(&p.body)
                    .find_map(|n| self.view.pulls.iter().find(|p| p.number == n))
            {
                content = content.child(self.pull_preview(pr));
            }
        }
        if let Some(file) = &p.file {
            content = content.child(
                self.hit(
                    row()
                        .max_w(px(390.))
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .mt(px(5.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(rgb(SELECT))
                        .child(icon("file-text", 23., DIM))
                        .child(
                            col()
                                .flex_1()
                                .child(bold(file.name.clone(), 14., WHITE))
                                .child(small(format!("{} bytes", file.size))),
                        )
                        .child(icon("arrow-down-to-line", 16., DIM)),
                    Act::Download(p.id),
                ),
            )
        }
        if !matches!(p.room, Room::Pull(_))
            && !matches!(p.room,Room::Direct(id) if !self.view.member(id).is_some_and(|m|m.active))
        {
            content = content.child(self.actions(p, thread));
        }
        row()
            .relative()
            .group("team-post")
            .items_start()
            .px(px(18.))
            .pt(px(if joined { 2. } else { 10. }))
            .pb(px(5.))
            .gap(px(10.))
            .flex_shrink_0()
            .hover(|d| d.bg(rgb(0x202226)))
            .child(
                div()
                    .w(px(36.))
                    .flex_shrink_0()
                    .when(!joined, |d| d.child(face(p.author, 36.))),
            )
            .child(content)
    }

    fn actions(&self, p: &Post, thread: bool) -> Div {
        let mut actions = row().gap(px(6.)).flex_wrap();
        for (emoji, by) in &p.reactions {
            let mine = by.contains(&self.view.me);
            actions = actions.child(
                self.hit(
                    row()
                        .bg(rgb(if mine { TINT } else { 0x282b30 }))
                        .border_1()
                        .border_color(rgb(if mine { LINK } else { LINE }))
                        .rounded_full()
                        .px(px(8.))
                        .h(px(24.))
                        .gap(px(5.))
                        .child(line(emoji.clone(), 14., WHITE))
                        .child(small(by.len().to_string())),
                    Act::React(p.id, emoji.clone()),
                ),
            )
        }
        let key = format!("reactions-{}", p.id);
        let expand = self.team.toggles.contains(&key);
        if !expand && p.reactions.is_empty() && (!thread || !self.replies.contains_key(&p.id)) {
            actions = actions
                .absolute()
                .top(px(0.))
                .right(px(14.))
                .bg(rgb(FIELD))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(SELECT))
                .invisible()
                .group_hover("team-post", |s| s.visible());
        }
        actions = actions.child(
            self.hit(
                row()
                    .justify_center()
                    .rounded_full()
                    .h(px(24.))
                    .w(px(27.))
                    .child(icon("face-slightly-smiling-plus", 16., DIM)),
                Act::Toggle(key),
            ),
        );
        if expand {
            for e in REACTIONS {
                if !p.reactions.iter().any(|(reaction, _)| reaction == e) {
                    actions = actions
                        .child(self.hit(line(e, 15., WHITE).px(px(3.)), Act::React(p.id, e.into())))
                }
            }
        }
        if thread {
            let mut reply = row().gap(px(5.)).rounded(px(4.)).h(px(24.)).px(px(4.));
            if let Some(replies) = self.replies.get(&p.id) {
                let n = replies.len();
                let mut authors = Vec::new();
                for r in replies.iter().rev() {
                    if !authors.contains(&r.author) {
                        authors.push(r.author)
                    }
                    if authors.len() == 3 {
                        break;
                    }
                }
                reply = reply
                    .children(authors.into_iter().map(|id| face(id, 18.)))
                    .child(bold(
                        if n == 1 {
                            "1 reply".into()
                        } else {
                            format!("{n} replies")
                        },
                        13.,
                        LINK,
                    ));
                if !self.compact
                    && let Some(last) = replies.last()
                {
                    reply = reply.child(small(format!(
                        "Last reply {}",
                        self.team.timestamp(last.time)
                    )));
                }
            } else {
                reply = reply
                    .child(icon("message-circle", 14., GRAY))
                    .child(small("Reply"))
            }
            actions = actions.child(self.hit(reply, Act::Go(Page::Thread(p.id))));
        }
        actions
    }

    pub(super) fn composer(&self) -> Div {
        let Some((room, reply)) = self.team.destination(self.view) else {
            return div();
        };
        let field = if reply.is_some() {
            "Reply in thread…".to_string()
        } else {
            format!("Message {}", self.room_name(&room))
        };
        let attached = self.team.outbox.file.as_ref().map(|(name, _)| name);
        let mut inner = col()
            .w_full()
            .bg(rgb(FIELD))
            .border_1()
            .border_color(rgb(0x53565b))
            .rounded(px(8.));
        if let Some(name) = attached {
            inner = inner.child(
                row()
                    .gap(px(6.))
                    .px(px(12.))
                    .pt(px(5.))
                    .child(icon("file-text", 16., DIM))
                    .child(label(name.clone()))
                    .child(self.tool("x", Act::ClearFile)),
            );
        }
        let mut peers = self
            .view
            .members
            .iter()
            .filter(|m| {
                m.active
                    && m.id != self.view.me
                    && match room {
                        Room::Lead => m.role == Role::Admin,
                        Room::Channel(_) => true,
                        Room::Direct(id) => id == m.id,
                        Room::Pull(_) => false,
                    }
            })
            .peekable();
        let has_peers = peers.peek().is_some();
        if has_peers && self.team.toggles.contains("mention") {
            let mut names = row()
                .gap(px(7.))
                .flex_wrap()
                .p(px(8.))
                .max_h(px(112.))
                .id("team-mentions")
                .overflow_y_scroll();
            for m in peers {
                names = names.child(
                    self.hit(
                        row()
                            .px(px(4.))
                            .rounded(px(4.))
                            .gap(px(5.))
                            .child(face(m.id, 17.))
                            .child(label(m.name.clone())),
                        Act::Insert(format!("@{} ", m.name)),
                    ),
                )
            }
            inner = inner.child(names);
        }
        if self.team.toggles.contains("emoji") {
            inner = inner.child(row().px(px(10.)).py(px(5.)).gap(px(10.)).children(
                REACTIONS.map(|e| self.hit(line(e, 17., WHITE), Act::Insert(e.to_string()))),
            ));
        }
        let send = self.team.online
            && !self.team.busy
            && (attached.is_some() || !self.team.draft_text(self.cx).trim().is_empty());
        let mut tools = row()
            .gap(px(4.))
            .h(px(37.))
            .px(px(6.))
            .when(room != Room::Lead || !self.team.runner, |s| {
                s.child(self.tool("paperclip", Act::Attach))
            })
            .child(self.tool("face-slightly-smiling", Act::Toggle("emoji".into())));
        if has_peers {
            tools = tools.child(self.tool("at-sign", Act::Toggle("mention".into())));
        }
        let arrow = row()
            .justify_center()
            .h(px(27.))
            .w(px(41.))
            .rounded(px(5.))
            .bg(rgb(if send { SEND } else { 0x34373a }))
            .child(icon(
                "send-horizontal",
                16.,
                if send { WHITE } else { GRAY },
            ));
        let arrow = if send {
            self.hit(arrow, Act::Send).into_any_element()
        } else {
            arrow.into_any_element()
        };
        inner = inner
            .child(
                div()
                    .px(px(7.))
                    .pt(px(6.))
                    .child(self.team.input(&field, self.cx)),
            )
            .child(tools.child(space()).child(arrow));
        col()
            .flex_shrink_0()
            .px(px(17.))
            .pt(px(7.))
            .pb(px(9.))
            .gap(px(4.))
            .child(inner)
            .child(
                row()
                    .child(space())
                    .child(line("Shift + Return to add a new line", 11., GRAY)),
            )
    }
}
