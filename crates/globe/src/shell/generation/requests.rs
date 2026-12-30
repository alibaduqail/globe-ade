use super::*;
use globe_core::git::{self, Area, Changes, Workspace};
use globe_engine::{
    engine::ThreadHandle,
    history::{Record, Visibility},
    thread::Action,
};
use gpui_component::input::TextareaState;
use std::{collections::HashMap, sync::Arc};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, PartialEq, Eq)]
struct Selection {
    root: PathBuf,
    name: String,
    generator: Generator,
}

impl Selection {
    fn current(cx: &App, purpose: Purpose) -> Option<Self> {
        let active = cx.try_global::<Active>()?;
        let (name, generator) = active.config.selected(purpose)?;
        Some(Self {
            root: active.root.clone(),
            name: name.into(),
            generator: generator.clone(),
        })
    }

    fn generate(self, purpose: Purpose, source: &str) -> Result<String> {
        let config = Config::read(&self.root)?;
        if config.selected(purpose) != Some((&*self.name, &self.generator)) {
            return Err("The generator changed. Review settings before trying again.");
        }
        self.generator.generate(purpose, source)
    }
}

fn first_local_prompt(record: &Record, text: &str, title: &str) -> bool {
    record.origin.is_none()
        && record.visibility == Visibility::Visible
        && record.turn_count() == 1
        && record
            .session
            .turns()
            .first()
            .and_then(|turn| turn.prompt.as_deref())
            == Some(text)
        && record.title == title
}

pub(crate) fn title_for<T: 'static>(thread: &ThreadHandle, text: &str, cx: &mut Context<T>) {
    let Some(selection) = Selection::current(cx, Purpose::Title) else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }
    let mut ordinary = Record::new(PathBuf::new());
    ordinary.name_after(text);
    let title = ordinary.title;
    if !thread.read(|t| first_local_prompt(t.record(), text, &title)) {
        return;
    }
    let source = text.to_owned();
    let thread = thread.clone();
    let selected = selection.clone();
    let content = source.clone();
    let result = cx.background_spawn(async move { selected.generate(Purpose::Title, &content) });
    cx.spawn(async move |owner, cx| {
        let Ok(answer) = result.await else {
            return;
        };
        let _ = owner.update(cx, |_, cx| {
            if Selection::current(cx, Purpose::Title).as_ref() == Some(&selection)
                && thread.read(|t| first_local_prompt(t.record(), &source, &title))
            {
                let _ = thread.desk_if_heard(Action::Rename(answer));
            }
        });
    })
    .detach();
}

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Branch(String),
    Staged(Workspace, Arc<Changes>),
}

impl Source {
    fn text(self) -> Result<String> {
        match self {
            Self::Branch(prompt) => Ok(prompt),
            Self::Staged(workspace, changes) => {
                let mut content = String::new();
                let staged = changes
                    .files
                    .iter()
                    .filter(|change| change.area == Area::Staged);
                for file in staged.take(16) {
                    if crate::index::names_a_secret(&file.path)
                        || file
                            .from
                            .as_deref()
                            .is_some_and(crate::index::names_a_secret)
                    {
                        return Err(
                            "Unstage files that may contain credentials before asking for a message.",
                        );
                    }
                    let preview = git::diff(&workspace, file)
                        .map_err(|_| "Refresh Changes and try again.")?;
                    if preview.change != *file {
                        return Err("The index changed. Refresh and try again.");
                    }
                    content.push_str(&format!("{} {}\n", file.kind, file.path.display()));
                    if let Ok(patch) = preview.patch {
                        let left = 40_000usize.saturating_sub(content.len());
                        content
                            .push_str(&patch[..patch.floor_char_boundary(left.min(patch.len()))]);
                        content.push('\n');
                    }
                    if content.len() >= 40_000 {
                        break;
                    }
                }
                Ok(content)
            }
        }
    }
}

#[derive(Clone)]
enum Field {
    Branch(Entity<InputState>),
    Commit(Entity<TextareaState>),
}

impl Field {
    fn value(&self, cx: &App) -> String {
        match self {
            Self::Branch(input) => input.read(cx).value().to_string(),
            Self::Commit(input) => input.read(cx).value().to_string(),
        }
    }

    fn set(&self, value: String, window: &mut Window, cx: &mut App) {
        match self {
            Self::Branch(input) => input.update(cx, |s, cx| s.set_value(value, window, cx)),
            Self::Commit(input) => input.update(cx, |s, cx| s.set_value(value, window, cx)),
        }
    }
}

enum Progress {
    Confirm,
    Sending,
    Failed(&'static str),
}

#[derive(Default)]
struct Jobs(HashMap<EntityId, Progress>);
impl Global for Jobs {}

pub(crate) fn branch_suggestion<T: 'static>(
    input: &Entity<InputState>,
    source: impl Fn(&T, &App) -> Option<String> + 'static,
    cx: &Context<T>,
) -> Option<Div> {
    suggest(
        Field::Branch(input.clone()),
        move |owner, cx| source(owner, cx).map(Source::Branch),
        cx,
    )
}

pub(crate) fn commit_suggestion<T: 'static>(
    input: &Entity<TextareaState>,
    source: impl Fn(&T) -> Option<(Workspace, Arc<Changes>)> + 'static,
    cx: &Context<T>,
) -> Option<Div> {
    suggest(
        Field::Commit(input.clone()),
        move |owner, _| source(owner).map(|(place, changes)| Source::Staged(place, changes)),
        cx,
    )
}

fn suggest<T: 'static>(
    field: Field,
    source: impl Fn(&T, &App) -> Option<Source> + 'static,
    cx: &Context<T>,
) -> Option<Div> {
    let (id, purpose, what, button_id) = match &field {
        Field::Branch(input) => (
            input.entity_id(),
            Purpose::Branch,
            "your draft or thread title",
            "branch-suggest",
        ),
        Field::Commit(input) => (
            input.entity_id(),
            Purpose::Commit,
            "up to 16 staged file diffs",
            "commit-suggest",
        ),
    };
    let active = cx.try_global::<Active>()?;
    let (name, generator) = active.config.selected(purpose)?;
    let state = cx.try_global::<Jobs>().and_then(|jobs| jobs.0.get(&id));
    let send = matches!(state, Some(Progress::Confirm));
    if matches!(state, Some(Progress::Sending)) {
        return Some(row().child(hint(format!("Asking {name}…"))));
    }
    let label = if send {
        "Send".to_owned()
    } else {
        format!("Suggest with {name}…")
    };
    let mut group = row();
    if send {
        group = group.child(hint(format!(
            "Send {what} to {}? Check for private text first.",
            generator.address()
        )));
    } else if let Some(Progress::Failed(message)) = state {
        group = group.child(hint(*message).text_color(ui::DANGER));
    }
    let source = std::rc::Rc::new(source);
    let expected = Selection::current(cx, purpose)?;
    let subject = (
        (id, label.clone()),
        (generator.address().to_owned(), generator.model.clone()),
    );
    let action = button(button_id, label)
        .small()
        .acts_on(subject)
        .on_click(cx.listener(move |owner, _, window, cx| {
            if Selection::current(cx, purpose).as_ref() != Some(&expected) {
                return;
            }
            if cx.try_global::<Jobs>().is_none() {
                cx.set_global(Jobs::default());
            }
            let jobs = &mut cx.global_mut::<Jobs>().0;
            if !send {
                if jobs.len() > 64 {
                    jobs.retain(|_, progress| matches!(progress, Progress::Sending));
                }
                jobs.insert(id, Progress::Confirm);
                cx.notify();
                return;
            }
            if !matches!(jobs.get(&id), Some(Progress::Confirm)) {
                return;
            }
            let Some(request) = source(owner, cx) else {
                cx.global_mut::<Jobs>().0.insert(
                    id,
                    Progress::Failed("Add a draft or stage your changes first."),
                );
                cx.notify();
                return;
            };
            let before = field.value(cx);
            let snapshot = request.clone();
            let selected = expected.clone();
            let worker = selected.clone();
            let target = field.clone();
            let source = source.clone();
            cx.global_mut::<Jobs>().0.insert(id, Progress::Sending);
            cx.notify();
            let job = cx.background_spawn(async move {
                let content = request.text()?;
                worker.generate(purpose, &content)
            });
            cx.spawn_in(window, async move |owner, cx| {
                let reply = job.await;
                let _ = owner.update_in(cx, |owner, window, cx| {
                    cx.global_mut::<Jobs>().0.remove(&id);
                    if Selection::current(cx, purpose).as_ref() == Some(&selected)
                        && target.value(cx) == before
                        && source(owner, cx).as_ref() == Some(&snapshot)
                    {
                        match reply {
                            Ok(value) => target.set(value, window, cx),
                            Err(message) => {
                                cx.global_mut::<Jobs>()
                                    .0
                                    .insert(id, Progress::Failed(message));
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }));
    Some(group.child(action).when(send, |r| {
        r.child(
            button(format!("{button_id}-cancel"), "Cancel")
                .small()
                .quiet()
                .acts_on(id)
                .on_click(cx.listener(|_, id, _, cx| {
                    cx.global_mut::<Jobs>().0.remove(id);
                    cx.notify();
                })),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::{Record, first_local_prompt};
    use std::path::PathBuf;

    #[test]
    fn titles_only_apply_to_the_first_original_prompt_and_unchanged_heading() {
        let prompt = "Fix checkout and explain the issue.";
        let mut record = Record::new(PathBuf::from("/example/app"));
        record.name_after(prompt);
        let title = record.title.clone();
        assert!(!first_local_prompt(&record, prompt, &title));
        record.session.import_exchange(prompt.into(), "Done".into());
        assert!(first_local_prompt(&record, prompt, &title));
        assert!(!first_local_prompt(&record, "Another prompt", &title));
        record.title = "Manual heading".into();
        assert!(!first_local_prompt(&record, prompt, &title));
        record.title.clone_from(&title);
        record.session.import_exchange("Next".into(), "Done".into());
        assert!(!first_local_prompt(&record, prompt, &title));
    }
}
