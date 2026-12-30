//! The menu that opens over the composer. After an `@` it has the project's files,
//! and choosing one inserts its path, never what is in it. After a `/` at the start
//! of a message it has app and provider commands. A $ selects a skill and a
//! colon inserts its instructions for editing.
mod expand;
mod skills;

use super::{Chat, Tool, scratch::OpenAccounts};
use crate::{
    accounts::Provider,
    files::{self, Folder, Follow, Listing},
    models::Catalog,
    press::{Fixed, Press},
    search::{self, Key},
    ui::{self, button},
};
use globe_core::{claude::ListedCommand, runtime::Own};
use globe_engine::thread::Action;
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
use std::{
    collections::BTreeSet,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

/// More rows than anyone scrolls through. Another letter finds the rest.
const MOST: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Local {
    Model,
    Permissions,
    Plan,
    Workspace,
    Clear,
    Fork,
    SideChat,
    Files,
    Terminal,
    Changes,
    Scripts,
    Details,
}

const LOCAL: &[(&str, &str, Local)] = &[
    ("model", "Choose model and effort", Local::Model),
    ("permissions", "Choose permissions", Local::Permissions),
    ("plan", "Toggle plan mode", Local::Plan),
    (
        "workspace",
        "Switch between local and new worktree",
        Local::Workspace,
    ),
    (
        "clear",
        "Start a fresh agent session and keep the transcript",
        Local::Clear,
    ),
    (
        "fork",
        "Continue from the last completed reply in a new thread",
        Local::Fork,
    ),
    ("files", "Browse files in this thread", Local::Files),
    ("side", "Ask a question in a side chat", Local::SideChat),
    ("btw", "Ask a question in a side chat", Local::SideChat),
    ("terminal", "Open the terminal", Local::Terminal),
    ("diff", "Review changes", Local::Changes),
    ("scripts", "Open project scripts", Local::Scripts),
    ("details", "Toggle thread details", Local::Details),
];

#[derive(Default)]
pub(super) struct Mentions {
    /// The list of the project's files, for as long as the menu is open.
    files: Option<Follow>,
    /// Sorts the files out, away from the window's thread.
    task: Option<Task<()>>,
    listed: bool,
    /// The files and folders of the project, the ones near the top first.
    places: Vec<Place>,
    side_chats: Vec<super::side_chat::Entry>,
    /// Says that some files are missing.
    limit: Option<String>,
    query: Key,
    /// The best matches, from the text as it last changed. A frame only draws them.
    pub(super) found: Vec<Found>,
    /// It lists commands and not files.
    commands: bool,
    expanding: bool,
    reading: bool,
    project_skills: Option<expand::Project>,
    /// More commands can be turned on.
    more: bool,
    /// Enter takes the selected row. Without it, the message goes out as it is.
    pub(super) takes: bool,
    pub(super) selected: usize,
    scroll: ScrollHandle,
    pub(super) visible: bool,
    /// Where the `@` is that Escape closed the list for.
    closed: Option<usize>,
}

/// A row of the menu.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Found {
    Place(PathBuf),
    SideChat { id: String, title: String },
    Command(ListedCommand),
    Skill(ListedCommand),
    Expand(ListedCommand, bool),
    Local(&'static str, &'static str, Local),
}

impl Found {
    fn key(&self) -> String {
        match self {
            Self::SideChat { id, .. } => format!("side-chat:{id}"),
            _ => self.name(),
        }
    }

    /// What tells it from the others, and is said of it.
    pub(super) fn name(&self) -> String {
        match self {
            Self::Place(path) => path.display().to_string(),
            Self::SideChat { title, .. } => format!("@{title}"),
            Self::Command(command) => format!("/{}", command.name),
            Self::Skill(skill) => format!("${}", skill.name),
            Self::Expand(skill, _) => format!(":{}", skill.name),
            Self::Local(name, _, _) => format!("/{name}"),
        }
    }
}

/// What the words before the cursor ask for.
enum Token {
    /// From an `@` on.
    Place(Range<usize>, String),
    /// All of the message so far, after its `/`.
    Command(Range<usize>, String),
    Skill(Range<usize>, String),
    Expand(Range<usize>, String),
}

impl Token {
    fn range(self) -> Range<usize> {
        match self {
            Self::Place(range, _)
            | Self::Command(range, _)
            | Self::Skill(range, _)
            | Self::Expand(range, _) => range,
        }
    }
}

struct Place {
    path: PathBuf,
    name: Key,
    whole: Key,
}

impl Place {
    fn new(path: PathBuf) -> Self {
        let name = path.file_name().unwrap_or_default();
        Self {
            name: Key::new(&name.to_string_lossy()),
            whole: Key::new(&path.to_string_lossy()),
            path,
        }
    }
}

/// The files and the folders they are in.
fn places(files: &[PathBuf]) -> Vec<Place> {
    let inside = files.iter().flat_map(|file| file.ancestors().skip(1));
    let folders: BTreeSet<&Path> = inside.filter(|dir| *dir != Path::new("")).collect();
    // The slash at the end tells a folder from a file, for the agent too.
    let folders: Vec<_> = folders.iter().map(|folder| folder.join("")).collect();
    let mut paths: Vec<_> = folders.into_iter().chain(files.iter().cloned()).collect();
    paths.sort_by_cached_key(|path| (path.components().count(), path.clone()));
    paths.into_iter().map(Place::new).collect()
}

impl Mentions {
    fn loading_skills(&self) -> bool {
        self.project_skills
            .as_ref()
            .is_some_and(expand::Project::loading)
    }

    fn find(&mut self) {
        let ranked = self.places.iter().enumerate().filter_map(|(i, place)| {
            let rank = search::rank(&self.query, &place.name, &place.whole)?;
            Some((rank, true, i))
        });
        let chats = self.side_chats.iter().enumerate().filter_map(|(i, entry)| {
            let name = Key::new(&entry.name);
            Some((search::rank(&self.query, &name, &name)?, false, i))
        });
        let mut ranked: Vec<_> = ranked.chain(chats).collect();
        ranked.sort_unstable();
        self.takes = true;
        let best = ranked.into_iter().take(MOST);
        self.found = best
            .map(|(_, file, i)| {
                if file {
                    Found::Place(self.places[i].path.clone())
                } else {
                    let entry = &self.side_chats[i];
                    Found::SideChat {
                        id: entry.id.clone(),
                        title: entry.name.clone(),
                    }
                }
            })
            .collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }

    /// Finds commands by their own name, then by the plugin they are in and by what
    /// they do.
    fn find_commands(&mut self, commands: &[ListedCommand], hidden: impl Fn(&str) -> bool) {
        let ranked = commands.iter().enumerate().filter_map(|(i, command)| {
            if !command.builtin && hidden(&command.name) {
                return None;
            }
            let own = command.name.rsplit(':').next().unwrap_or_default();
            let around = Key::new(&format!("{} {}", command.name, command.description));
            Some((search::rank(&self.query, &Key::new(own), &around)?, i))
        });
        let mut ranked: Vec<_> = ranked.collect();
        ranked.sort_unstable();
        // A command that only has the words in what it is for is a suggestion, and one
        // that is written out needs nothing more.
        let written = |i: usize| Key::new(&commands[i].name) == self.query;
        self.takes = ranked
            .first()
            .is_some_and(|&(rank, i)| rank < 3 && !written(i));
        let best = ranked.into_iter().take(MOST);
        let command = |i: usize| Found::Command(commands[i].clone());
        self.found = best.map(|(_, i)| command(i)).collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }

    /// Whether the arrow keys belong to the list.
    pub(super) fn listed(&self) -> bool {
        self.visible && !self.found.is_empty()
    }
}

/// Whether an `@` after this character starts a mention. It doesn't in an
/// address, a package name or a path. Japanese has no spaces between words, so
/// it does after any letter that isn't ASCII.
fn starts_after(before: char) -> bool {
    !before.is_ascii_alphanumeric() && !"._-/@".contains(before)
}

impl Chat {
    fn mention_token(&self, cx: &App) -> Option<Token> {
        let input = self.draft_field()?.read(cx);
        let value = input.value();
        let end = input.cursor();
        let before = value.get(..end)?;
        // Japanese keyboards type the wide ones.
        if let Some(query) = before.strip_prefix(['/', '／']) {
            // What follows the command is a message like any other.
            if !query.contains(char::is_whitespace) {
                return Some(Token::Command(0..end, query.to_owned()));
            }
        }
        let (start, sign) = before
            .rmatch_indices(['@', '＠', '$', '＄', ':', '：'])
            .find(|(at, sign)| {
                !matches!(*sign, ":" | "：")
                    || *at == 0
                    || before[..*at].ends_with(char::is_whitespace)
            })?;
        if before[..start]
            .chars()
            .next_back()
            .is_some_and(|before| !starts_after(before))
        {
            return None;
        }
        let query = &before[start + sign.len()..];
        if query.contains(char::is_whitespace) || query.starts_with('"') {
            return None;
        }
        if matches!(sign, "$" | "＄" | ":" | "：") {
            if query
                .chars()
                .any(|c| !c.is_alphanumeric() && !"-_.:".contains(c))
            {
                return None;
            }
            return Some(if matches!(sign, ":" | "：") {
                Token::Expand(start..end, query.to_owned())
            } else {
                Token::Skill(start..end, query.to_owned())
            });
        }
        Some(Token::Place(start..end, query.to_owned()))
    }

    pub(super) fn draft_changed(&mut self, cx: &mut Context<Self>) {
        self.filled = None;
        self.track_reply(cx);
        self.keep_draft(cx);
        cx.notify();
        if self.mentions.reading {
            self.mentions = Mentions::default();
        } else if self.mentions.expanding {
            self.mentions.limit = None;
        }
        let (range, query) = match self.mention_token(cx) {
            Some(Token::Place(range, query)) => (range, query),
            Some(Token::Command(_, query)) => return self.list_commands(&query, None, false, cx),
            Some(Token::Skill(range, query)) => {
                return self.list_commands(&query, Some(range.start), false, cx);
            }
            Some(Token::Expand(range, query)) => {
                return self.list_commands(&query, Some(range.start), true, cx);
            }
            None => {
                self.mentions = Mentions::default();
                return;
            }
        };
        if self.mentions.commands {
            self.mentions = Mentions::default();
        }
        if self.mentions.closed == Some(range.start) {
            return;
        }
        self.mentions.closed = None;
        self.mentions.query = Key::new(&query);
        if !self.mentions.visible {
            self.mentions.side_chats = self
                .side_entries()
                .into_iter()
                .filter(|entry| entry.has_turns)
                .collect();
        }
        self.mentions.find();
        if std::mem::replace(&mut self.mentions.visible, true) {
            return;
        }
        let root = self.working_directory();
        self.mentions.files = Some(Folder::each(&root, cx, |chat, listed, cx| {
            match listed {
                Ok(listing) => chat.sort_mentions(listing, cx),
                Err(error) => {
                    let _ = chat.thread.desk(Action::Report(error));
                    chat.mentions = Mentions::default();
                }
            }
            cx.notify();
        }));
    }

    /// The commands or the model are others now, also under an open menu.
    pub(super) fn commands_changed(&mut self, cx: &mut Context<Self>) {
        match self.mention_token(cx) {
            Some(Token::Command(_, query)) => self.list_commands(&query, None, false, cx),
            Some(Token::Skill(range, query)) => {
                self.list_commands(&query, Some(range.start), false, cx)
            }
            Some(Token::Expand(range, query)) => {
                self.list_commands(&query, Some(range.start), true, cx)
            }
            _ if self.mentions.commands => self.mentions = Mentions::default(),
            _ => {}
        }
    }

    fn list_commands(
        &mut self,
        query: &str,
        skill: Option<usize>,
        expand: bool,
        cx: &mut Context<Self>,
    ) {
        if self.mentions.closed == Some(skill.unwrap_or(0)) {
            return;
        }
        let model = self.model(cx);
        let expand = expand && model.provider != Provider::Acp;
        if !self.mentions.commands || self.mentions.expanding != expand {
            self.mentions = Mentions::default();
        }
        self.mentions.expanding = expand;
        if expand {
            self.list_project_skills(model.provider, cx);
        }
        let catalog = cx.global::<Catalog>();
        let can_side_chat = self.can_start_side_chat();
        let offers_plan = self.thread.read(|t| t.offers_plan(catalog));
        let goals = self.thread.read(|t| t.goal_support(catalog));
        let (can_clear, commands) = self.thread.read(|t| {
            (
                !t.busy() && !t.record().sources.is_empty(),
                t.acp_commands(&model),
            )
        });
        let menu = &mut self.mentions;
        menu.query = Key::new(query);
        menu.more = model.provider == Provider::Claude && catalog.own() == Own::Nothing;
        let listed: &[ListedCommand] = match &commands {
            _ if expand && menu.more => &[],
            Some(commands) if skill.is_some() => &commands.skills[..],
            Some(commands) => &commands.slash[..],
            None => catalog.commands(&model),
        };
        let rules = cx
            .try_global::<crate::shell::HiddenSkills>()
            .filter(|_| model.provider != Provider::Acp)
            .map(|rules| {
                (
                    rules,
                    self.thread
                        .read(|t| globe_engine::engine::space_id(&t.record().project)),
                )
            });
        let extra;
        let candidates = if let Some(project) = &menu.project_skills {
            extra = project.with_personal(listed);
            extra.as_slice()
        } else {
            listed
        };
        menu.find_commands(candidates, |name| {
            rules
                .as_ref()
                .is_some_and(|(rules, id)| rules.hidden(id, name))
        });
        if skill.is_some() || model.provider == Provider::Codex {
            menu.found = menu
                .found
                .drain(..)
                .filter_map(|found| match found {
                    Found::Command(cmd) if expand && !cmd.builtin && skills::valid(&cmd.name) => {
                        let project = !listed
                            .iter()
                            .any(|item| item.name.eq_ignore_ascii_case(&cmd.name));
                        Some(Found::Expand(cmd, project))
                    }
                    Found::Command(cmd) if !cmd.builtin => Some(Found::Skill(cmd)),
                    _ => None,
                })
                .collect();
            if expand
                && matches!(menu.found.first(),Some(Found::Expand(cmd,_)) if cmd.name.eq_ignore_ascii_case(query))
            {
                menu.takes = true;
            }
        }
        if skill.is_none() {
            let query = query.to_lowercase();
            if "goal".starts_with(&query) {
                menu.found.retain(|found| !matches!(found, Found::Command(cmd) if cmd.name.eq_ignore_ascii_case("goal")));
                if let Some(support) = goals {
                    let hint = match support {
                        globe_core::goals::Support::Claude => "[criteria | clear]",
                        _ => "[criteria | pause | resume | clear]",
                    };
                    let goal = Found::Command(ListedCommand {
                        name: "goal".into(),
                        description: "Set or show this agent’s goal".into(),
                        hint: hint.into(),
                        builtin: true,
                    });
                    if query == "goal" {
                        menu.found.insert(0, goal);
                        menu.takes = false;
                    } else {
                        if menu.found.is_empty() {
                            menu.takes = true;
                        }
                        menu.found.push(goal);
                    }
                }
            }
            for &(name, label, action) in LOCAL {
                if action == Local::SideChat && !can_side_chat {
                    continue;
                }
                if action == Local::Clear && !can_clear {
                    continue;
                }
                if (model.provider == Provider::Acp && action == Local::Permissions)
                    || (!offers_plan && action == Local::Plan)
                {
                    continue;
                }
                if name.starts_with(&query) {
                    if commands.is_some() {
                        // An advertised command cannot shadow a built-in action.
                        menu.found.retain(|found| !matches!(found, Found::Command(cmd) if cmd.name.eq_ignore_ascii_case(name)));
                    }
                    if menu.found.is_empty() {
                        menu.takes = true;
                    }
                    if name == query {
                        menu.found.insert(0, Found::Local(name, label, action));
                        menu.takes = true;
                    } else if !menu.found.iter().any(|f| f.name() == format!("/{name}")) {
                        menu.found.push(Found::Local(name, label, action));
                    }
                }
            }
        }
        (menu.listed, menu.commands) = (true, true);
        // A message can also start with a path.
        let command = !query.contains('/');
        menu.visible = !menu.found.is_empty()
            || (menu.more && command)
            || menu.reading
            || menu.loading_skills();
    }

    /// Takes a new list of files, and keeps the place in the menu.
    fn sort_mentions(&mut self, listing: Arc<Listing>, cx: &mut Context<Self>) {
        self.mentions.limit = listing.limit();
        self.mentions.task = Some(cx.spawn(async move |this, cx| {
            let sort = async move { places(&listing.paths) };
            let places = cx.background_spawn(sort).await;
            let _ = this.update(cx, |chat, cx| {
                let menu = &mut chat.mentions;
                let selected = menu.selected;
                menu.places = places;
                menu.listed = true;
                menu.find();
                menu.selected = selected.min(menu.found.len().saturating_sub(1));
                cx.notify();
            });
        }));
    }

    fn choose_mention(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut found = self.mentions.found.iter();
        let Some(chosen) = found.find(|found| found.key() == name).cloned() else {
            return;
        };
        let Some(token) = self.mention_token(cx) else {
            return;
        };
        let range = token.range();
        if let Found::SideChat { id, title } = chosen {
            self.mention_side_chat(id, title, range, window, cx);
            return;
        }
        if let Found::Expand(skill, project) = &chosen {
            self.expand_skill(skill.name.clone(), *project, range, window, cx);
            return;
        }
        self.mentions = Mentions::default();
        if let Found::Local(name, _, Local::SideChat) = chosen {
            self.draft(window, cx).update(cx, |input, cx| {
                input.set_selected_range(range, cx);
                input.replace(format!("/{name} "), window, cx);
            });
            self.focus_draft(window, cx);
            return;
        }
        if let Found::Local(_, _, command) = chosen {
            self.run_local(command, range, window, cx);
            return;
        }
        let claude = self.thread.choice().provider == Provider::Claude;
        self.draft(window, cx).update(cx, |input, cx| {
            let text = match &chosen {
                Found::Place(path) => {
                    let before = input.value()[..range.start].chars().next_back();
                    // The agent looks for the `@` after a space.
                    let joined = before.is_some_and(|c| !c.is_ascii() && !c.is_whitespace());
                    let gap = if joined { " " } else { "" };
                    format!("{gap}{} ", files::mention(path))
                }
                Found::Skill(skill) if claude && range.start == 0 => format!("/{} ", skill.name),
                Found::Command(_) | Found::Skill(_) => format!("{} ", chosen.name()),
                Found::Local(..) | Found::Expand(..) | Found::SideChat { .. } => return,
            };
            input.set_selected_range(range, cx);
            input.replace(text, window, cx);
        });
        self.focus_draft(window, cx);
        cx.notify();
    }

    fn mention_side_chat(
        &mut self,
        id: String,
        title: String,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.draft_value(cx);
        let Some(thread) = self.thread.engine().thread(&id) else {
            return;
        };
        let owner = self.id().to_owned();
        self.mentions = Mentions {
            visible: true,
            reading: true,
            limit: Some("Reading side chat…".into()),
            ..Default::default()
        };
        self.mentions.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move {
                super::side_chat::mention_quote(&thread, &owner, &title)
            }).await;
            let _ = this.update_in(cx, |chat, window, cx| {
                chat.mentions = Mentions::default();
                cx.notify();
                if chat.draft_value(cx) != before
                    || !matches!(chat.mention_token(cx), Some(Token::Place(token, _)) if token == range)
                {
                    return;
                }
                match result {
                    Ok(text) if before.len() + text.len() <= 64 << 10
                        && before.lines().count() + text.lines().count() <= 1_000 =>
                    {
                        chat.draft(window, cx).update(cx, |field, cx| {
                            field.set_selected_range(range, cx);
                            field.replace(text, window, cx);
                        });
                    }
                    result => {
                        let why = result.err().unwrap_or_else(|| {
                            "This reply is too long. Open the side chat to select a shorter passage.".into()
                        });
                        let _ = chat.thread.desk(Action::Report(why));
                    }
                }
                chat.focus_draft(window, cx);
            });
        }));
        cx.notify();
    }

    /// Keyboard and round-button submission must not send a local control
    /// to the agent just because its completion menu was dismissed.
    pub(super) fn local_command(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.draft_value(cx);
        if let Some(question) = globe_engine::side_chat::question(&text) {
            self.mentions = Mentions::default();
            self.side_command(question, cx);
            return true;
        }
        let Some(word) = text.trim_end().strip_prefix(['/', '／']) else {
            return false;
        };
        let Some(&(_, _, action)) = LOCAL.iter().find(|(name, _, _)| *name == word) else {
            return false;
        };
        self.mentions = Mentions::default();
        self.run_local(action, 0..text.len(), window, cx);
        true
    }

    fn run_local(
        &mut self,
        action: Local,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let refusal = match action {
            Local::Plan if !self.can_toggle_plan(cx) => {
                Some("Plan mode is unavailable for this agent right now.")
            }
            Local::Permissions if self.thread.choice().provider == Provider::Acp => {
                Some("This ACP agent controls its own modes.")
            }
            Local::Workspace if !self.can_toggle_workspace(cx) => {
                Some("Choose a workspace before the first message or before opening tools.")
            }
            Local::Clear if self.thread.busy() => {
                Some("Stop the agent before starting a fresh session.")
            }
            Local::Changes if !self.reviewable() || self.thread.busy() => {
                Some("Changes are available in a Git checkout when the thread is idle.")
            }
            _ if !self.can_open_tool(cx) => Some("Wait for the workspace to be ready."),
            _ => None,
        };
        if let Some(why) = refusal {
            let _ = self.thread.desk(Action::Report(why.into()));
            cx.notify();
            return;
        }
        let fork = if action == Local::Fork {
            match self.latest_fork() {
                Ok(reply) => Some(reply),
                Err(why) => {
                    let _ = self.thread.desk(Action::Report(why.into()));
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        self.draft(window, cx).update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            input.replace(String::new(), window, cx);
        });
        self.focus_draft(window, cx);
        match action {
            Local::Model => self.choose_model(window, cx),
            Local::Permissions => self.choose_permissions(window, cx),
            Local::Plan => self.toggle_plan(cx),
            Local::Workspace => self.toggle_workspace(window, cx),
            Local::Files => self.open_tool(Tool::Files, window, cx),
            Local::Terminal => self.open_tool(Tool::Terminal, window, cx),
            Local::Scripts => self.open_tool(Tool::Run, window, cx),
            Local::Changes => self.open_review(window, cx),
            Local::Details => self.toggle_details(cx),
            Local::SideChat => self.new_side_chat(cx),
            Local::Fork => {
                if let Some(reply) = fork {
                    self.fork_reply(reply, cx);
                }
            }
            Local::Clear => {
                if let Some(index) = self
                    .thread
                    .read(|t| t.record().sources.last_key_value().map(|(n, _)| *n))
                {
                    let _ = self.thread.desk(Action::StartFresh(index));
                    self.follow_quiet(cx);
                }
            }
        }
        cx.notify();
    }

    fn step_mention(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let menu = &mut self.mentions;
        let n = menu.found.len();
        menu.selected = match menu.takes {
            true => (menu.selected + if forward { 1 } else { n - 1 }) % n,
            // Nothing was selected yet.
            false if forward => 0,
            false => n - 1,
        };
        menu.takes = true;
        menu.scroll.scroll_to_item(menu.selected);
        cx.notify();
    }

    fn take_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let menu = &self.mentions;
        if let Some(chosen) = menu.found.get(menu.selected) {
            let name = chosen.key();
            self.choose_mention(&name, window, cx);
        }
    }

    pub(super) fn with_mentions(
        &self,
        mut root: Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let menu = &self.mentions;
        if !menu.visible {
            return root;
        }
        root = root.capture_action(cx.listener(|this, _: &Escape, _, cx| {
            cx.stop_propagation();
            this.mentions = Mentions {
                closed: this.mention_token(cx).map(|token| token.range().start),
                ..Mentions::default()
            };
            cx.notify();
        }));
        if menu.reading || (menu.loading_skills() && menu.found.is_empty()) {
            root = root
                .capture_action(cx.listener(|_, _: &Enter, _, cx| cx.stop_propagation()))
                .capture_action(cx.listener(|_, _: &IndentInline, _, cx| cx.stop_propagation()));
        } else if menu.listed() {
            root = root
                .when(menu.takes, |root| {
                    root.capture_action(
                        cx.listener(|this, _: &Enter, w, cx| this.take_mention(w, cx)),
                    )
                })
                .capture_action(
                    cx.listener(|this, _: &IndentInline, w, cx| this.take_mention(w, cx)),
                )
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_mention(false, cx)))
                .capture_action(
                    cx.listener(|this, _: &MoveDown, _, cx| this.step_mention(true, cx)),
                );
        }
        let rows = menu.found.iter().enumerate();
        let commands = menu.commands;
        let rows = rows.map(|(i, found)| self.mention_row(i, found, cx));
        let list = div()
            .id("mentions")
            .debug_selector(|| "mentions".into())
            .role(Role::ListBox)
            .aria_label(if commands {
                "Commands"
            } else if !menu.side_chats.is_empty() {
                "Files, folders and side chats"
            } else {
                "Files and folders"
            })
            .flex_shrink_0()
            // Eight rows, unless the window is low.
            .max_h(px(200.).min(window.viewport_size().height * 0.35))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .text_size(ui::pt(12.))
            .text_color(ui::TEXT)
            .children(rows)
            .when(menu.loading_skills(), |list| {
                list.child(
                    div()
                        .px(px(8.))
                        .text_color(ui::MUTED)
                        .child("Finding project skills…"),
                )
            })
            .when(
                menu.found.is_empty() && !commands && !menu.reading,
                |list| {
                    list.child(if menu.listed {
                        "No matching files"
                    } else {
                        "Finding files…"
                    })
                },
            )
            .children(menu.limit.clone().map(|limit| {
                div()
                    .debug_selector(|| "mentions-limit".into())
                    .px(px(8.))
                    .py(px(4.))
                    .text_color(ui::MUTED)
                    .child(limit)
            }));
        let more = menu.more.then(|| {
            div()
                .debug_selector(|| "own-skills-off".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .px(px(8.))
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .child("Your own Claude Code skills and commands are off.")
                .child(
                    button("turn-on-skills", "Turn on…")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenAccounts))),
                )
        });
        root.child(list).children(more)
    }

    fn mention_row(&self, i: usize, found: &Found, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = i == self.mentions.selected && self.mentions.takes;
        let (title, beside, hint, paths) = match found {
            Found::Place(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let folder = path.to_string_lossy().ends_with('/');
                let slash = if folder { "/" } else { "" };
                let inside = path.parent().map(|parent| parent.display().to_string());
                (format!("{name}{slash}"), inside, None, true)
            }
            Found::Local(_, label, _) => (found.name(), Some((*label).to_string()), None, false),
            Found::SideChat { .. } => (
                found.name(),
                Some("Side chat".into()),
                Some("Quote reply".into()),
                false,
            ),
            Found::Command(command) | Found::Skill(command) => {
                let hint = Some(command.hint.clone()).filter(|hint| !hint.is_empty());
                (found.name(), Some(command.description.clone()), hint, false)
            }
            Found::Expand(skill, project) => {
                let origin = if *project { "Project" } else { "Personal" };
                let detail = if skill.description.is_empty() {
                    origin.to_owned()
                } else {
                    format!("{origin} · {}", skill.description)
                };
                (
                    found.name(),
                    Some(detail),
                    Some("Insert text".to_owned()),
                    false,
                )
            }
        };
        let name = found.name();
        div()
            .id(("mention", i))
            .debug_selector(|| format!("mention-{i}"))
            .flex()
            .gap(px(8.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .cursor_pointer()
            .role(Role::ListBoxOption)
            .aria_label(name.clone())
            .aria_selected(selected)
            .map(|row| match selected {
                true => row.bg(ui::SELECTED),
                false => row.hover(|s| s.bg(ui::HOVER)),
            })
            .child(div().min_w_0().truncate().child(title))
            .children(beside.filter(|beside| !beside.is_empty()).map(|beside| {
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    // The end of a path tells it apart, and the start of a sentence.
                    .when(paths, |beside| beside.text_ellipsis_start())
                    .text_color(ui::MUTED)
                    .child(beside)
            }))
            // What to write after it matters least while choosing.
            .children(hint.map(|hint| {
                div()
                    .max_w(relative(0.3))
                    .truncate()
                    .text_color(ui::FAINT)
                    .child(hint)
            }))
            .acts_on(found.key())
            .on_click(cx.listener(|this, name: &String, w, cx| this.choose_mention(name, w, cx)))
    }
}

#[cfg(test)]
mod tests {
    use crate::{archive::Worker, chat::tests::open, files::Folder, history::Record};
    use gpui::TestAppContext;

    #[gpui::test]
    fn a_list_with_missing_files_says_so(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.md"), "").unwrap();
        let worker = Worker::start(tmp.path().join("support"));
        let (_chat, w) = open(cx, Record::new(root.clone()), &worker);
        w.simulate_input("@a.m");
        w.run_until_parked();
        assert!(w.debug_bounds("mention-0").is_some());
        assert!(w.debug_bounds("mentions-limit").is_none());
        let folder = w.update(|_, cx| Folder::at(&root, cx));
        folder.update(w, |folder, cx| folder.cut(cx));
        w.run_until_parked();
        assert!(w.debug_bounds("mentions-limit").is_some());
    }
}
