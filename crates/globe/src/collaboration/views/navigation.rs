use super::*;

impl Ui<'_, '_> {
    pub(super) fn project(&self) -> Div {
        let tile = row()
            .size(px(41.))
            .rounded(px(11.))
            .border_2()
            .border_color(rgb(DIM))
            .justify_center()
            .child(
                row()
                    .size(px(33.))
                    .rounded(px(7.))
                    .justify_center()
                    .bg(rgb(0xcee9e5))
                    .child(icon("globe", 26., 0x123e41)),
            );
        col()
            .items_center()
            .w(px(56.))
            .flex_shrink_0()
            .bg(rgb(0x1d2024))
            .border_r_1()
            .border_color(rgb(LINE))
            .pt(px(12.))
            .gap(px(15.))
            .child(self.hit(tile, Act::Open(Dialog::Settings)))
            .child(self.tool("users", Act::Go(Page::Members)))
            .when(self.view.admin(), |d| {
                d.child(self.tool("plus", Act::Open(Dialog::Invite)))
            })
    }

    pub(super) fn rail(&self) -> Div {
        let p = &self.team.page;
        let home = self
            .view
            .channels
            .first()
            .map_or(Page::Members, |s| Page::Room(Room::Channel(s.clone())));
        let peer = Page::Room(Room::Direct(self.contacts().first().map_or(0, |m| m.id)));
        let mut d = col()
            .flex_shrink_0()
            .w(px(if self.compact { 61. } else { 71. }))
            .bg(rgb(RAIL))
            .items_center()
            .pt(px(10.))
            .gap(px(5.))
            .border_r_1()
            .border_color(rgb(LINE));
        let pending = if self.view.admin() {
            self.view
                .runs
                .iter()
                .filter(|r| r.state == Progress::Waiting)
                .count()
        } else {
            0
        };
        let sum = |direct: bool| {
            self.unread
                .iter()
                .filter(|(room, _)| matches!(room, Room::Direct(_)) == direct)
                .map(|(_, count)| *count)
                .sum::<usize>()
        };
        for (title, glyph, dest, selected, n) in [
            (
                "Home",
                "house",
                home,
                matches!(
                    p,
                    Page::Room(Room::Channel(_) | Room::Pull(_))
                        | Page::Drafts
                        | Page::Threads
                        | Page::Thread(_)
                        | Page::Members
                        | Page::Pulls
                ),
                0,
            ),
            (
                "DMs",
                "messages-square",
                peer,
                matches!(p, Page::Room(Room::Direct(_))),
                sum(true),
            ),
            (
                "Activity",
                "bell",
                Page::Activity(None),
                matches!(p, Page::Activity(_)),
                sum(false),
            ),
            ("Files", "files", Page::Files, *p == Page::Files, 0),
            (
                "Agents",
                "shapes",
                Page::Room(Room::Lead),
                *p == Page::Room(Room::Lead),
                pending,
            ),
        ] {
            let symbol = row()
                .size(px(37.))
                .relative()
                .rounded(px(10.))
                .justify_center()
                .when(selected, |d| d.bg(rgb(0x4a4d51)))
                .child(icon(glyph, 20., WHITE))
                .when(n > 0, |d| {
                    d.child(div().absolute().right(px(-6.)).top(px(-3.)).child(count(n)))
                });
            let tile = col()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .rounded(px(7.))
                .w(px(56.))
                .h(px(62.))
                .flex_shrink_0()
                .child(symbol)
                .child(bold(title, 11.5, FG));
            d = d.child(self.hit(tile, Act::Go(dest)));
        }
        d.child(space())
            .child(self.tool("settings", Act::Open(Dialog::Settings)))
            .child(self.hit(
                div().mb(px(16.)).mt(px(4.)).child(face(self.view.me, 32.)),
                Act::Open(Dialog::Access),
            ))
    }

    fn entry(&self, glyph: &str, title: &str, p: Page) -> Stateful<Div> {
        let selected = self.team.page == p;
        let n = match &p {
            Page::Room(r) => self.unread.get(r).copied().unwrap_or(0),
            _ => 0,
        };
        let strong = selected || n > 0;
        let c = if strong { WHITE } else { DIM };
        let item = row()
            .rounded(px(5.))
            .px(px(10.))
            .gap(px(9.))
            .flex_shrink_0()
            .h(px(30.))
            .when(selected, |d| d.bg(rgb(SELECT)));
        let item = if let Page::Room(Room::Direct(id)) = &p {
            item.child(face(*id, 19.))
        } else {
            item.child(icon(glyph, 16., c))
        };
        self.hit(
            item.child(
                line(title.to_owned(), 14.5, c)
                    .flex_1()
                    .when(n > 0, |d| d.font_weight(FontWeight::BOLD)),
            )
            .when(n > 0, |d| d.child(count(n))),
            Act::Go(p),
        )
    }

    fn category(&self, title: &'static str) -> Stateful<Div> {
        let arrow = if self.team.toggles.contains(title) {
            "chevron-right"
        } else {
            "chevron-down"
        };
        self.hit(
            row()
                .h(px(29.))
                .rounded(px(5.))
                .gap(px(7.))
                .px(px(4.))
                .child(icon(arrow, 14., DIM))
                .child(line(title, 13.5, DIM)),
            Act::Toggle(title.to_owned()),
        )
    }

    pub(super) fn contacts(&self) -> Vec<&Member> {
        let mut peers: Vec<_> = self
            .view
            .members
            .iter()
            .filter(|m| {
                m.id != self.view.me && (m.active || self.latest.contains_key(&Room::Direct(m.id)))
            })
            .collect();
        peers.sort_by_key(|m| {
            std::cmp::Reverse(self.latest.get(&Room::Direct(m.id)).map(|post| post.id))
        });
        peers
    }

    pub(super) fn sidebar(&self) -> Div {
        let title = row()
            .pl(px(14.))
            .pr(px(8.))
            .h(px(49.))
            .flex_shrink_0()
            .child(
                self.hit(
                    row()
                        .gap(px(7.))
                        .flex_1()
                        .child(bold(self.view.name.clone(), 18., WHITE))
                        .child(icon("chevron-down", 15., WHITE)),
                    Act::Open(Dialog::Settings),
                ),
            )
            .child(self.tool("square-pen", Act::Go(Page::Members)));
        let find = self.hit(
            row()
                .mx(px(10.))
                .px(px(8.))
                .gap(px(6.))
                .rounded(px(7.))
                .h(px(30.))
                .flex_shrink_0()
                .bg(rgb(0x121416))
                .border_1()
                .border_color(rgb(0x3e4145))
                .child(icon("list-filter", 15., DIM))
                .child(line("Find a conversation…", 13.5, DIM)),
            Act::Search,
        );
        let mut body = col()
            .py(px(9.))
            .px(px(9.))
            .flex_shrink_0()
            .child(self.entry("messages-square", "Threads", Page::Threads))
            .child(self.entry("send", "Drafts & sent", Page::Drafts))
            .child(self.entry("contact-round", "Directory", Page::Members))
            .child(div().my(px(10.)).child(rule()))
            .child(self.entry("git-pull-request", "Pull requests", Page::Pulls));
        for pull in self
            .view
            .pulls
            .iter()
            .rev()
            .filter(|pr| !matches!(pr.status.as_str(), "Merged" | "Closed"))
            .take(5)
        {
            body = body.child(self.entry(
                "lock",
                &format!("pr-{} · {}", pull.number, pull.title),
                Page::Room(Room::Pull(pull.number)),
            ))
        }
        body = body.child(
            row()
                .mt(px(12.))
                .child(self.category("Channels"))
                .child(space())
                .when(self.view.admin(), |d| {
                    d.child(self.tool("plus", Act::Open(Dialog::Channel)))
                }),
        );
        if !self.team.toggles.contains("Channels") {
            for room in &self.view.channels {
                body = body.child(self.entry("hash", room, Page::Room(Room::Channel(room.clone()))))
            }
        }
        body = body.child(row().mt(px(12.)).child(self.category("Direct messages")));
        if !self.team.toggles.contains("Direct messages") {
            for peer in self.contacts() {
                body = body.child(self.entry(
                    "user-round",
                    &peer.name,
                    Page::Room(Room::Direct(peer.id)),
                ))
            }
            if self.view.admin() {
                body = body.child(
                    self.hit(
                        row()
                            .gap(px(8.))
                            .rounded(px(6.))
                            .px(px(11.))
                            .h(px(30.))
                            .child(icon("user-round-plus", 15., DIM))
                            .child(label("Invite people")),
                        Act::Open(Dialog::Invite),
                    ),
                )
            }
        }
        col()
            .w(px(if self.compact { 210. } else { 241. }))
            .flex_shrink_0()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(title)
            .child(find)
            .child(scroll("team-sidebar").child(body))
    }

    pub(super) fn people(&self) -> Stateful<Div> {
        let people = self.view.members.iter().filter(|m| m.active);
        let total = people.clone().count();
        let pictures = people.take(3).enumerate().map(|(n, m)| {
            div()
                .when(n > 0, |d| d.ml(px(-4.)))
                .border_1()
                .border_color(rgb(BACK))
                .rounded(px(4.))
                .child(face(m.id, 20.))
        });
        self.hit(
            row()
                .gap(px(6.))
                .px(px(6.))
                .py(px(4.))
                .rounded(px(5.))
                .child(row().children(pictures))
                .child(bold(total.to_string(), 13., DIM)),
            Act::Go(Page::Members),
        )
    }
}
