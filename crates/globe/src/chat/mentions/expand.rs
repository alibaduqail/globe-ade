use super::{Chat, Found, ListedCommand, Mentions, Provider, Token, skills};
use gpui::{AppContext, Context, Task, Window};
use std::{ops::Range, path::PathBuf};

pub(super) struct Project {
    provider: Provider,
    root: PathBuf,
    names: Vec<String>,
    scan: Option<Task<()>>,
}

impl Project {
    pub(super) fn loading(&self) -> bool {
        self.scan.is_some()
    }

    pub(super) fn with_personal(&self, personal: &[ListedCommand]) -> Vec<ListedCommand> {
        let mut items = personal.to_vec();
        for name in &self.names {
            if !personal
                .iter()
                .any(|cmd| cmd.name.eq_ignore_ascii_case(name))
            {
                items.push(ListedCommand {
                    name: name.clone(),
                    description: String::new(),
                    hint: String::new(),
                    builtin: false,
                });
            }
        }
        items
    }
}

impl Chat {
    pub(super) fn list_project_skills(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if self.thread.read(|thread| thread.instructions()) != Some(true) {
            self.mentions.project_skills = None;
            return;
        }
        let root = self.working_directory();
        if self
            .mentions
            .project_skills
            .as_ref()
            .is_some_and(|project| project.root == root && project.provider == provider)
        {
            return;
        }
        let source = root.clone();
        let scan = cx.spawn(async move |this, cx| {
            let names = cx
                .background_spawn(async move { skills::project_names(provider, &source) })
                .await;
            let _ = this.update(cx, |chat, cx| {
                let Some(project) = &mut chat.mentions.project_skills else {
                    return;
                };
                project.scan = None;
                project.names = names;
                chat.commands_changed(cx);
                cx.notify();
            });
        });
        self.mentions.project_skills = Some(Project {
            provider,
            root,
            names: vec![],
            scan: Some(scan),
        });
    }

    pub(super) fn expand_skill(
        &mut self,
        name: String,
        project: bool,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mentions.reading {
            return;
        }
        let before = self.draft_value(cx);
        let model = self.model(cx);
        let provider = model.provider;
        let root = project.then(|| self.working_directory());
        if project && self.thread.read(|thread| thread.instructions()) != Some(true) {
            return;
        }
        self.mentions.reading = true;
        self.mentions.limit = Some("Reading skill…".into());
        self.mentions.task = Some(cx.spawn_in(window, async move |this, cx| {
            let key = name.clone();
            let source = root.clone();
            let result = cx
                .background_spawn(async move { skills::read(provider, source.as_deref(), &key) })
                .await;
            let _ = this.update_in(cx, |chat, window, cx| {
                chat.mentions.reading = false;
                chat.mentions.limit = None;
                chat.commands_changed(cx);
                let current = matches!(
                    chat.mention_token(cx), Some(Token::Expand(token, _)) if token == range
                );
                let allowed = chat.mentions.found.iter().any(|entry| {
                    matches!(entry, Found::Expand(skill, scope) if skill.name == name && *scope == project)
                });
                if !current
                    || !allowed
                    || chat.draft_value(cx) != before
                    || chat.model(cx) != model
                    || root.is_some_and(|path| chat.working_directory() != path)
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(body) => {
                        chat.mentions = Mentions::default();
                        chat.draft(window, cx).update(cx, |field, cx| {
                            field.set_selected_range(range, cx);
                            field.replace(format!("{body} "), window, cx);
                        });
                    }
                    Err(reason) => {
                        chat.mentions.limit = Some(reason.to_owned());
                        chat.mentions.takes = false;
                    }
                }
                chat.focus_draft(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }
}
