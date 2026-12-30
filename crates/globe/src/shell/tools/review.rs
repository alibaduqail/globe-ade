use super::*;
use std::{ffi::OsString, path::PathBuf};

impl Shell {
    pub(super) fn discover_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let open = self.tools.discovered.is_some();
        button(
            "tools-discover",
            if open {
                "Hide results"
            } else {
                "Find in agents"
            },
        )
        .small()
        .when(self.tools.pending.is_some() || !self.tools.loaded, |b| {
            b.off("Wait for your profile to load.")
        })
        .acts_on(Serial(self.tools.revision))
        .on_click(cx.listener(move |s, _, _, cx| {
            if open {
                s.tools.discovered = None;
                s.tools.revision += 1;
                cx.notify();
            } else {
                s.find_agent_tools(std::env::home_dir(), |key| std::env::var_os(key), cx);
            }
        }))
    }

    pub(super) fn find_agent_tools(
        &mut self,
        home: Option<PathBuf>,
        variable: impl Fn(&str) -> Option<OsString> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.tools.pending.is_some() || self.tools.editor.is_some() || !self.tools.loaded {
            return;
        }
        let Some(home) = home else {
            self.tools.error = Some("Your home folder is unavailable.".into());
            cx.notify();
            return;
        };
        let scope = self.tools.scope.clone();
        let project = scope.as_ref().and_then(|id| {
            self.spaces
                .iter()
                .find(|space| space_id(&space.project.root) == *id)
                .map(|space| space.project.root.clone())
        });
        self.tools.error = None;
        self.tools.remove = None;
        self.tools.revision += 1;
        let scan = cx.background_spawn(async move {
            discovery::read(
                &home,
                project.as_deref(),
                variable,
                globe_core::policy::current(),
            )
        });
        self.tools.pending = Some(cx.spawn(async move |this, cx| {
            let search = scan.await;
            let _ = this.update(cx, |s, cx| {
                s.tools.pending = None;
                let current = scope == s.tools.scope
                    && scope.as_ref().is_none_or(|id| {
                        s.spaces
                            .iter()
                            .any(|space| space_id(&space.project.root) == *id)
                    });
                s.tools.discovered = current.then_some(search);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn review_servers(&self, search: &discovery::Search, cx: &Context<Self>) -> Div {
        let rows = search.servers.iter().enumerate().map(|(index, item)| {
            let kind = if matches!(item.server.transport, Transport::Http { .. }) {
                "HTTP"
            } else {
                "Command"
            };
            let note = if item.omitted {
                " · Check missing fields"
            } else {
                ""
            };
            row()
                .child(
                    column()
                        .flex_1()
                        .gap(px(2.))
                        .child(div().truncate().child(item.name.clone()))
                        .child(hint(format!("{} · {kind}{note}", item.source))),
                )
                .child(
                    button(format!("tools-review-{index}"), "Review…")
                        .small()
                        .acts_on((item.name.clone(), Serial(self.tools.revision)))
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.edit_tool(Edit::Review(index), w, cx)),
                        ),
                )
        });
        column().bg(ui::RAISED).rounded(px(10.)).p(px(14.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Found in your agents"))
            .child(hint(if search.servers.is_empty() {
                "No compatible servers found in your agent settings."
            } else {
                "Review a disabled copy for the selected scope. Globe leaves provider files alone and omits arguments and literal header or environment values."
            }))
            .when(search.skipped > 0, |d| d.child(hint("Some entries were skipped. Add custom commands and URLs manually.")))
            .children(rows)
    }
}
