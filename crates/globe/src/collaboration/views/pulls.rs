use super::*;

fn status(pr: &Pull) -> Div {
    let color = match pr.status.as_str() {
        "Merged" => 0xc6a5ff,
        "Closed" => PINK,
        "Open" => GREEN,
        _ => DIM,
    };
    bold(pr.status.clone(), 13., color)
}

fn run_label(run: &Run) -> (&'static str, u32) {
    match run.state {
        Progress::Waiting => ("Awaiting review", AMBER),
        Progress::Running => ("Submitting", LINK),
        Progress::Finished => ("Submitted", GREEN),
        Progress::Declined => ("Declined", DIM),
        Progress::Failed => ("Submission failed", PINK),
        Progress::Superseded => ("Superseded", DIM),
    }
}

impl Ui<'_, '_> {
    pub(super) fn pulls(&self) -> Div {
        let mut head = heading("git-pull-request", "Pull requests").child(space());
        if self.view.repo.is_some() {
            head = head
                .child(self.button("Track PR", Act::Open(Dialog::Track), false))
                .child(self.button("New PR", Act::Open(Dialog::CreatePr), true));
        }
        let mut list = scroll("team-pulls");
        if self.view.repo.is_none() {
            list = list.child(empty(
                "git-branch",
                "No GitHub repository",
                "Start a team in a checkout with a GitHub remote to track pull requests.",
            ))
        } else if self.view.pulls.is_empty() {
            list = list.child(empty(
                "git-pull-request",
                "No pull requests yet",
                "Track a pull request by number or open one from your current branch.",
            ))
        }
        for pr in self.view.pulls.iter().rev() {
            let name = format!("#{}  {}", pr.number, pr.title);
            let detail = format!("{} → {}  ·  {}", pr.author, pr.base, pr.checks);
            let item = row()
                .gap(px(12.))
                .px(px(18.))
                .py(px(15.))
                .flex_shrink_0()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(icon("git-pull-request", 18., DIM))
                .child(
                    col()
                        .flex_1()
                        .gap(px(4.))
                        .child(bold(name, 15., WHITE))
                        .child(label(detail)),
                )
                .child(status(pr));
            list = list.child(self.hit(item, page(Room::Pull(pr.number))));
        }
        col().flex_1().child(head).child(rule()).child(list)
    }

    pub(super) fn pull_preview(&self, pr: &Pull) -> Div {
        let mut links = row().gap(px(8.)).flex_wrap().child(self.button(
            "Open PR channel",
            page(Room::Pull(pr.number)),
            false,
        ));
        if pr.can_rerun
            && matches!(pr.status.as_str(), "Open" | "Draft")
            && self.active_request(pr.number).is_none()
        {
            links = links.child(self.button(
                "Request rerun",
                Act::Open(Dialog::Request(pr.number)),
                false,
            ));
        }
        let title = format!("#{}  {}", pr.number, pr.title);
        col()
            .mt(px(5.))
            .gap(px(6.))
            .pl(px(12.))
            .border_l_2()
            .border_color(rgb(SELECT))
            .child(
                row()
                    .gap(px(7.))
                    .child(icon("git-pull-request", 15., GREEN))
                    .child(status(pr))
                    .child(small(format!("{} → {}", pr.author, pr.base))),
            )
            .child(self.hit(bold(title, 15., LINK), Act::Link(pr.number)))
            .child(label(pr.checks.clone()))
            .child(links)
    }

    fn active_request(&self, n: u64) -> Option<&Run> {
        self.view
            .runs
            .iter()
            .find(|r| r.number == n && matches!(r.state, Progress::Waiting | Progress::Running))
    }

    pub(super) fn pull(&self, n: u64) -> Div {
        let Some(pr) = self.view.pulls.iter().find(|pr| pr.number == n) else {
            return empty(
                "git-pull-request",
                "Pull request unavailable",
                "Open Pull requests to see the latest list.",
            );
        };
        let head = heading("git-pull-request", format!("pr-{n}"))
            .child(status(pr))
            .child(space())
            .when(self.view.admin() && self.team.runner, |s| {
                s.child(self.button("Ask lead", Act::AskLead(n), false))
            })
            .child(self.tool("refresh-ccw", Act::Refresh(n)))
            .child(self.tool("square-arrow-out-up-right", Act::Link(n)));
        let rev: String = pr.head.chars().take(8).collect();
        let detail = format!("{} · {} → {}", pr.author, rev, pr.base);
        let info = col()
            .px(px(17.))
            .pb(px(13.))
            .gap(px(4.))
            .flex_shrink_0()
            .child(bold(pr.title.clone(), 16., WHITE))
            .child(label(detail))
            .child(line(
                pr.checks.clone(),
                13.,
                if pr.can_rerun { AMBER } else { DIM },
            ));
        let active = self.active_request(n);
        let mut actions = row().flex_wrap().gap(px(8.)).min_h(px(30.));
        if let Some(run) = active {
            let (label, c) = run_label(run);
            actions = actions
                .child(pill(label, c))
                .child(small(format!("Requested by {}", self.name(run.by))));
            if self.view.admin() && run.state == Progress::Waiting && run.head == pr.head {
                actions = actions.child(self.button(
                    "Review request",
                    Act::Open(Dialog::Review(run.id)),
                    true,
                ))
            }
        } else if pr.can_rerun && matches!(pr.status.as_str(), "Open" | "Draft") {
            actions = actions
                .child(self.button("Request rerun", Act::Open(Dialog::Request(n)), true))
                .child(small("Requires admin review"))
        }
        if self.view.admin() && pr.can_merge {
            actions = actions.child(space()).child(self.button(
                "Merge pull request",
                Act::Open(Dialog::Merge(n)),
                true,
            ));
        }
        let bottom = col()
            .flex_shrink_0()
            .mx(px(17.))
            .pt(px(12.))
            .pb(px(14.))
            .gap(px(8.))
            .border_t_1()
            .border_color(rgb(LINE))
            .child(row().gap(px(7.)).child(icon("lock", 14., GRAY)).child(text(
                "Read-only updates from GitHub and Globe.",
                13.,
                DIM,
            )))
            .when(
                active.is_some() || pr.can_rerun || (self.view.admin() && pr.can_merge),
                |d| d.child(actions),
            );
        col()
            .flex_1()
            .child(head)
            .child(info)
            .child(rule())
            .child(self.messages(&Room::Pull(n), None))
            .child(bottom)
    }

    fn requests(&self) -> Stateful<Div> {
        let mut list = scroll("team-requests");
        if self.view.runs.is_empty() {
            return list.child(div().p(px(16.)).child(text(
                "Requests to rerun failed checks will appear here.",
                13.5,
                DIM,
            )));
        }
        for run in self.view.runs.iter().rev() {
            let (state, c) = run_label(run);
            let details = format!("{} · #pr-{}", self.name(run.by), run.number);
            let item = col()
                .gap(px(4.))
                .flex_shrink_0()
                .px(px(16.))
                .py(px(12.))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(
                    row()
                        .gap(px(7.))
                        .child(face(run.by, 18.))
                        .child(bold(details, 13.5, WHITE)),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(line(state, 13., c))
                        .when_some(run.admin, |d, id| d.child(small(self.name(id).to_owned()))),
                );
            list = list.child(self.hit(item, page(Room::Pull(run.number))));
        }
        list
    }

    pub(super) fn agents(&self) -> Div {
        let admin = self.view.admin();
        let mut nav = col()
            .flex_shrink_0()
            .w(px(if self.compact { 221. } else { 270. }))
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(heading("shapes", "Agents & tools"))
            .child(rule());
        let lead = row()
            .mx(px(9.))
            .my(px(12.))
            .rounded(px(6.))
            .bg(rgb(SELECT))
            .py(px(10.))
            .px(px(11.))
            .gap(px(10.))
            .child(icon("globe", 21., WHITE))
            .child(
                col()
                    .flex_1()
                    .child(bold("Project lead", 14., WHITE))
                    .child(small("Admins only")),
            )
            .child(icon("lock", 14., DIM));
        nav = nav
            .child(lead)
            .child(
                self.hit(
                    row()
                        .gap(px(8.))
                        .px(px(16.))
                        .h(px(38.))
                        .child(icon("git-pull-request", 16., DIM))
                        .child(label("Pull requests")),
                    Act::Go(Page::Pulls),
                ),
            )
            .child(heading("inbox", "Requests"))
            .child(rule())
            .child(self.requests());
        let panel = if admin {
            let hint = if self.team.runner {
                "Only admins can prompt the project lead. It can delegate to project workers."
            } else {
                "Private admin discussion. No project lead is connected."
            };
            col()
                .flex_1()
                .child(self.chat_header(&Room::Lead))
                .child(rule())
                .child(
                    row()
                        .gap(px(7.))
                        .px(px(18.))
                        .py(px(12.))
                        .child(icon("shield-check", 16., DIM))
                        .child(text(hint, 13.5, DIM)),
                )
                .child(self.messages(&Room::Lead, None))
                .child(self.composer())
        } else {
            let mut content=scroll("team-available-checks").gap(px(14.)).p(px(18.))
              .child(text("Only admins can prompt the project lead. You can request a rerun of failed checks from a pull request. An admin reviews each request.",14.,DIM));
            for pr in self
                .view
                .pulls
                .iter()
                .filter(|pr| pr.can_rerun && matches!(pr.status.as_str(), "Open" | "Draft"))
            {
                content = content.child(
                    self.hit(
                        row()
                            .gap(px(8.))
                            .py(px(10.))
                            .child(icon("git-pull-request", 17., DIM))
                            .child(bold(format!("#{}  {}", pr.number, pr.title), 14., LINK)),
                        page(Room::Pull(pr.number)),
                    ),
                )
            }
            col()
                .flex_1()
                .child(heading("lock", "Project lead"))
                .child(rule())
                .child(content)
                .child(row().p(px(16.)).child(self.button(
                    "View pull requests",
                    Act::Go(Page::Pulls),
                    false,
                )))
        };
        row()
            .items_stretch()
            .flex_1()
            .min_h_0()
            .child(nav)
            .child(panel)
    }
}
