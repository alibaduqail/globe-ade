use super::{Shell, column, hint};
use crate::{glyph, shell::status::Twins, ui};
use globe_engine::engine::cli::theme::Layout;
use gpui::{AnyElement, App, Div, Pixels, div, prelude::*, px};
use std::collections::HashMap;

const LINES: [&str; 3] = ["top", "middle", "bottom"];

pub(in crate::shell) struct List {
    pub twins: Twins,
    pub layout: Layout,
    pub custom: HashMap<(usize, usize), Row>,
}

pub(in crate::shell) struct Row {
    terminal: bool,
    branch: bool,
    pull: Option<u64>,
    issues: usize,
    subagents: usize,
    heights: [u8; 3],
}

impl List {
    pub(in crate::shell) fn new(
        shell: &Shell,
        project: Option<usize>,
        twins: Twins,
        cx: &App,
    ) -> Self {
        let layout = shell.appearance.prefs.rows.clone();
        let mut custom = HashMap::new();
        if !layout.is_stock() {
            let mut agents = HashMap::new();
            for (space, group) in shell.spaces.iter().enumerate() {
                if project.is_some_and(|index| index != space) {
                    continue;
                }
                for (i, thread) in group.threads.iter().enumerate() {
                    let activity = thread.read(cx).sidebar_activity();
                    if let Some(parent) = activity.running_for {
                        *agents.entry(parent).or_insert(0) += 1;
                    }
                    custom.insert(
                        (space, i),
                        Row {
                            terminal: activity.terminal,
                            branch: activity.branch,
                            pull: activity.pull,
                            issues: activity.issues,
                            subagents: 0,
                            heights: [0; 3],
                        },
                    );
                }
            }
            for (&(space, i), row) in &mut custom {
                let id = shell.spaces[space].threads[i].read(cx).id();
                row.subagents = agents.get(id).copied().unwrap_or_default();
                row.heights = LINES.map(|line| row.line_height(&layout, line));
            }
        }
        Self {
            twins,
            layout,
            custom,
        }
    }
}

pub(in crate::shell) struct Parts {
    pub title: Div,
    pub project: Div,
    pub icon: Div,
    pub provider: AnyElement,
    pub time: AnyElement,
    pub status: bool,
    pub warning: Option<AnyElement>,
    pub branch: Option<String>,
}

impl Row {
    fn line_height(&self, layout: &Layout, line: &str) -> u8 {
        let mut filled = layout.keep() || line == "top";
        for (item, form) in layout.line(line) {
            filled |= match item {
                "title" if form == "wrap" => return 40,
                "terminals" => self.terminal,
                "branch" => self.branch,
                "issues" => self.issues > 0,
                "pullRequest" => self.pull.is_some(),
                "subagents" => self.subagents > 0,
                "spacer" => false,
                _ => true,
            };
        }
        if filled { 20 } else { 0 }
    }

    pub(in crate::shell) fn height(&self) -> Pixels {
        let height = self
            .heights
            .iter()
            .filter(|&&h| h > 0)
            .map(|&h| h + 2)
            .sum::<u8>();
        px(f32::from(height) + 8.)
    }

    pub(in crate::shell) fn arrange(&self, layout: &Layout, parts: Parts) -> Div {
        let mut title = Some(parts.title);
        let mut icon = Some(parts.icon);
        let mut project = Some(parts.project);
        let mut provider = Some(parts.provider);
        let mut time = Some(parts.time);
        let mut result = column().gap(px(2.));
        for (i, line) in LINES.into_iter().enumerate() {
            let height = self.heights[i];
            if height == 0 {
                continue;
            }
            let mut row = div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .flex()
                .gap(px(5.))
                .items_center();
            for (item, form) in layout.line(line) {
                let element = match item {
                    "title" => title.take().map(|t| {
                        if form == "wrap" {
                            t.min_w_0().line_clamp(2)
                        } else {
                            t.truncate()
                        }
                        .into_any_element()
                    }),
                    "projectIcon" => icon.take().map(IntoElement::into_any_element),
                    "projectName" => project.take().map(IntoElement::into_any_element),
                    "agents" => provider.take(),
                    "time" => time.take(),
                    "branch" => parts.branch.as_ref().map(|branch| {
                        div()
                            .min_w_0()
                            .flex()
                            .gap(px(3.))
                            .items_center()
                            .child(glyph::BRANCH.draw(px(13.), ui::SIDE_MUTED))
                            .when(form != "compact", |d| {
                                d.child(div().truncate().child(branch.clone()))
                            })
                            .into_any_element()
                    }),
                    "environment" => Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .child(glyph::SERVER.draw(px(13.), ui::SIDE_MUTED))
                            .when(form != "compact", |d| d.child("Local"))
                            .into_any_element(),
                    ),
                    "terminals" if self.terminal => Some(
                        glyph::TERMINAL
                            .draw(px(14.), ui::SIDE_MUTED)
                            .into_any_element(),
                    ),
                    "subagents" if self.subagents > 0 => Some(
                        div()
                            .flex()
                            .gap(px(2.))
                            .items_center()
                            .child(glyph::SPLIT.draw(px(13.), ui::SIDE_MUTED))
                            .child(self.subagents.to_string())
                            .into_any_element(),
                    ),
                    "pullRequest" => self
                        .pull
                        .map(|n| div().child(format!("PR #{n}")).into_any_element()),
                    "issues" if self.issues > 0 => Some(
                        div()
                            .child(format!(
                                "{} issue{}",
                                self.issues,
                                if self.issues == 1 { "" } else { "s" }
                            ))
                            .into_any_element(),
                    ),
                    "spacer" => Some(div().flex_1().into_any_element()),
                    _ => None,
                };
                row = row.children(element);
            }
            let mut outer = div()
                .w_full()
                .h(px(f32::from(height)))
                .flex()
                .gap(px(5.))
                .items_center()
                .text_size(ui::pt(12.))
                .line_height(ui::pt(16.))
                .text_color(ui::SIDE_MUTED)
                .child(row);
            if i == 0 && parts.status && !layout.shows("time") {
                outer = outer.children(time.take());
            }
            result = result.child(outer);
        }
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .flex_1()
            .min_w_0()
            .child(result.min_w_0().flex_1())
            .children(parts.warning)
    }
}

pub(super) fn review(layout: &Layout) -> Div {
    let mut panel = column()
        .debug_selector(|| "theme-review-rows".into())
        .gap(px(5.))
        .child("Sidebar thread rows");
    if layout.is_stock() {
        return panel.child(hint("Restore Globe’s default thread rows."));
    }
    for (line, label) in [
        ("top", "Top"),
        ("middle", "Middle"),
        ("bottom", "Bottom"),
        ("hidden", "Hidden"),
    ] {
        let items = layout
            .line(line)
            .map(|(item, form)| {
                let name = match item {
                    "projectIcon" => "Project icon",
                    "projectName" => "Project",
                    "pullRequest" => "Pull request",
                    "time" => "Time or status",
                    "agents" => "Provider",
                    "spacer" => "↔",
                    _ => item,
                };
                if form.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name} ({form})")
                }
            })
            .collect::<Vec<_>>();
        if !items.is_empty() {
            panel = panel.child(hint(format!("{label}   {}", items.join("  ·  "))));
        }
    }
    panel.child(hint(if layout.keep() {
        "Keep empty lines. Status and permission alerts stay visible."
    } else {
        "Collapse empty lines. Status and permission alerts stay visible."
    }))
}
