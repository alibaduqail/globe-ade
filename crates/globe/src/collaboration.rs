//! Project messages live in their own window and never use the personal agent board.
use crate::press::Press;
use globe_core::collab::{Command, Member, Post, Progress, Pull, Role, Room, Run, SendId, View};
use globe_host::collaboration::Client;
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod actions;
mod dialogs;
mod icons;
mod views;

fn icon(name: &str, sz: f32, color: u32) -> Svg {
    svg()
        .data(icons::bytes(name))
        .size(px(sz))
        .flex_shrink_0()
        .text_color(rgb(color))
}

pub(crate) fn button_icon() -> Svg {
    icon("messages-square", 15., 0xaaaaaa)
}

#[derive(Default)]
struct Windows(HashMap<PathBuf, AnyWindowHandle>);
impl Global for Windows {}

pub(crate) fn open(project: PathBuf, name: String, cx: &mut App) {
    if let Some(handle) = cx.default_global::<Windows>().0.get(&project).copied()
        && handle.update(cx, |_, w, _| w.activate_window()).is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(1180.), px(790.)), cx);
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(850.), px(590.))),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("{name} — Team messages").into()),
                appears_transparent: cfg!(target_os = "macos"),
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            app_id: Some(crate::APP_ID.into()),
            ..Default::default()
        },
        move |w, cx| {
            cx.default_global::<Windows>()
                .0
                .insert(project.clone(), w.window_handle());
            let team = cx.new(|cx| Team::new(project, name, w, cx));
            cx.new(|cx| gpui_component::Root::new(team, w, cx))
        },
    );
    opened.detach_and_log_err(cx);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Page {
    Room(Room),
    Threads,
    Thread(u64),
    Activity(Option<u64>),
    Files,
    Members,
    Pulls,
    Drafts,
}

impl Page {
    fn conversation<'a>(&'a self, view: &'a View) -> Option<(&'a Room, Option<u64>)> {
        match self {
            Self::Room(room) => Some((room, None)),
            Self::Thread(id) | Self::Activity(Some(id)) => {
                let post = view.posts.iter().find(|p| p.id == *id)?;
                let main = matches!(self, Self::Activity(_))
                    && matches!(post.room, Room::Direct(_) | Room::Pull(_))
                    && post.reply.is_none();
                Some((&post.room, (!main).then_some(post.reply.unwrap_or(post.id))))
            }
            _ => None,
        }
    }

    fn read_command(&self, view: &View) -> Option<Command> {
        let (room, thread) = self.conversation(view)?;
        let last = view
            .posts
            .iter()
            .rfind(|p| &p.room == room && p.in_conversation(thread))?;
        let through = match thread {
            Some(root) => view.thread_seen.get(&root),
            None => view.seen.iter().find(|(r, _)| r == room).map(|(_, id)| id),
        };
        if through.is_some_and(|id| *id >= last.id) {
            return None;
        }
        Some(Command::Seen {
            room: room.clone(),
            thread,
            through: last.id,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Dialog {
    Invite,
    Revoke(u64),
    Channel,
    Track,
    CreatePr,
    Request(u64),
    Review(u64),
    Merge(u64),
    Access,
    Settings,
    Host,
    Join,
    Invitation,
    Disconnect,
    Prompt,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Act {
    Go(Page),
    Open(Dialog),
    Back,
    React(u64, String),
    Download(u64),
    Link(u64),
    Refresh(u64),
    AskLead(u64),
    Send,
    Attach,
    ClearFile,
    Insert(String),
    Filter(usize),
    Toggle(String),
    Close,
    Confirm,
    Decline,
    CopyPath,
    CopyCode,
    Dismiss,
    Retry,
    Search,
}

#[derive(Hash)]
struct Target {
    action: Act,
    page: Page,
    dialog: Option<Dialog>,
}
impl crate::press::Subject for Target {}

struct Draft {
    editor: Entity<TextareaState>,
    outbox: Outbox,
}

#[derive(Default)]
struct Outbox {
    file: Option<(String, String)>,
    // The draft owns the destination. Replacing or clearing its file starts a new outbox.
    pending: Option<(String, SendId)>,
}

impl Outbox {
    fn post(&mut self, room: Room, reply: Option<u64>, body: &str) -> Command {
        let send_id = match &self.pending {
            Some((old, id)) if old == body => *id,
            _ => {
                let id = SendId::generate();
                self.pending = Some((body.to_owned(), id));
                id
            }
        };
        Command::Post {
            send_id,
            room,
            reply,
            body: body.to_owned(),
            file: self.file.clone(),
        }
    }
}

struct Team {
    project: PathBuf,
    name: String,
    dir: Option<PathBuf>,
    client: Option<Client>,
    view: Option<View>,
    online: bool,
    runner: bool,
    busy: bool,
    syncing: bool,
    last_check: Instant,
    pull_cursor: usize,
    page: Page,
    history: Vec<Page>,
    scroll: ScrollHandle,
    filter: usize,
    toggles: HashSet<String>,
    next_id: Cell<usize>,
    searching: bool,
    search_box: Entity<InputState>,
    query: String,
    draft: Entity<TextareaState>,
    drafts: HashMap<Page, Draft>,
    outbox: Outbox,
    dialog: Option<Dialog>,
    fields: Vec<Entity<InputState>>,
    invitation: Option<String>,
    notice: Option<String>,
    copied: bool,
}

impl Team {
    fn new(project: PathBuf, name: String, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_box =
            cx.new(|cx| InputState::new(w, cx).placeholder("Search messages, people and channels"));
        cx.subscribe(
            &search_box,
            |this: &mut Self, field, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = field.read(cx).value().to_string();
                    cx.notify();
                }
            },
        )
        .detach();
        let dir = dirs::config_dir().map(|d| {
            d.join("Globe ADE/teams")
                .join(globe_engine::engine::space_id(&project))
        });
        let mut team = Self {
            project,
            name,
            dir,
            client: None,
            view: None,
            online: false,
            runner: false,
            busy: false,
            syncing: false,
            last_check: Instant::now(),
            pull_cursor: 0,
            page: Page::Room(Room::Channel("general".into())),
            history: vec![],
            scroll: ScrollHandle::new(),
            filter: 0,
            toggles: HashSet::new(),
            next_id: Cell::new(0),
            searching: false,
            search_box,
            query: String::new(),
            draft: Self::editor(w, cx),
            drafts: HashMap::new(),
            outbox: Outbox::default(),
            dialog: None,
            fields: vec![],
            invitation: None,
            notice: None,
            copied: false,
        };
        team.resume(cx, w);
        cx.spawn_in(w, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if this.update_in(cx, |team, w, cx| team.sync(w, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        team
    }

    fn editor(w: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        let draft = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(1, 7)
                .submit_on_enter(true)
                .placeholder("Write a message")
        });
        cx.subscribe_in(&draft, w, |this, field, e: &InputEvent, w, cx| {
            if this.draft != *field || this.dialog.is_some() || this.searching {
                return;
            }
            match e {
                InputEvent::PressEnter { shift: false, .. } => this.press(Act::Send, w, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        })
        .detach();
        draft
    }

    fn search(&self) -> bool {
        self.searching
    }
    fn action(&self, button: Div, act: Act, cx: &Context<Self>) -> Stateful<Div> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let subject = Target {
            action: act,
            page: self.page.clone(),
            dialog: self.dialog.clone(),
        };
        button
            .id(("team-control", id))
            .role(gpui::Role::Button)
            .cursor_pointer()
            .acts_on(subject)
            .on_click(
                cx.listener(|this, target: &Target, w, cx| {
                    this.press(target.action.clone(), w, cx)
                }),
            )
    }

    fn input(&self, placeholder: &str, _cx: &App) -> AnyElement {
        Textarea::new(&self.draft)
            .appearance(false)
            .bordered(false)
            .aria_label(placeholder.to_owned())
            .w_full()
            .text_size(px(15.))
            .into_any_element()
    }
    fn draft_text(&self, cx: &App) -> String {
        self.draft.read(cx).value().to_string()
    }
    fn update_placeholder(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = &self.view else { return };
        let Some((room, reply)) = self.destination(v) else {
            return;
        };
        let text = match room {
            _ if reply.is_some() => "Reply in thread…".to_owned(),
            Room::Direct(id) => format!(
                "Message {}",
                v.member(id).map_or("teammate", |m| m.name.as_str())
            ),
            Room::Channel(name) => format!("Message #{name}"),
            Room::Lead if self.runner => "Ask the project lead…".to_owned(),
            Room::Lead => "Message workspace admins".to_owned(),
            Room::Pull(_) => return,
        };
        self.draft
            .update(cx, |d, cx| d.set_placeholder(text, w, cx));
    }
    fn drafts(&self, cx: &App) -> Vec<(Page, String)> {
        self.drafts
            .iter()
            .map(|(p, d)| {
                let t = d.editor.read(cx).value().to_string();
                (
                    p.clone(),
                    if t.trim().is_empty() {
                        d.outbox
                            .file
                            .as_ref()
                            .map(|(name, _)| name.clone())
                            .unwrap_or_default()
                    } else {
                        t
                    },
                )
            })
            .collect()
    }
    fn timestamp(&self, unix: i64) -> String {
        let zone = jiff::tz::TimeZone::system();
        let t = jiff::Timestamp::from_second(unix)
            .unwrap_or_default()
            .to_zoned(zone.clone());
        let today = jiff::Timestamp::now().to_zoned(zone).date();
        t.strftime(if t.date() == today {
            "%-I:%M %p"
        } else {
            "%b %-d"
        })
        .to_string()
    }
    fn destination(&self, v: &View) -> Option<(Room, Option<u64>)> {
        let (room, reply) = self.page.conversation(v)?;
        let writable = match room {
            Room::Channel(c) => v.channels.contains(c),
            Room::Direct(id) => v.member(*id).is_some_and(|m| m.active && m.id != v.me),
            Room::Lead => v.admin(),
            Room::Pull(_) => false,
        };
        writable.then(|| (room.clone(), reply))
    }
    fn navigate(&mut self, page: Page, remember: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.close_search(w, cx);
        self.toggles.remove("emoji");
        self.toggles.remove("mention");
        if self.page != page {
            if remember {
                if self.history.len() >= 64 {
                    self.history.remove(0);
                }
                self.history.push(self.page.clone());
            }
            if !self.draft_text(cx).trim().is_empty() || self.outbox.file.is_some() {
                self.drafts.insert(
                    self.page.clone(),
                    Draft {
                        editor: self.draft.clone(),
                        outbox: std::mem::take(&mut self.outbox),
                    },
                );
            }
            let restored = self.drafts.remove(&page);
            self.draft = if let Some(d) = restored {
                self.outbox = d.outbox;
                d.editor
            } else {
                self.outbox = Outbox::default();
                Self::editor(w, cx)
            };
            self.page = page;
        }
        self.scroll = ScrollHandle::new();
        self.scroll.scroll_to_bottom();
        self.update_placeholder(w, cx);
        self.read_visible(w, cx);
    }
    fn close_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.searching {
            self.searching = false;
            self.query.clear();
            self.search_box
                .update(cx, |input, cx| input.set_value("", w, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, Outbox, Page, Role, Room, SendId, View, views};
    use globe_core::collab::Store;

    #[test]
    fn opening_rooms_and_threads_only_reads_the_displayed_conversation() -> Result<(), String> {
        let profile = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = profile.path().join("team");
        let (mut team, owner) = Store::create(&path, "Studio", "Ava", None)?;
        let invite = team
            .apply(
                &owner,
                Command::Invite {
                    name: "Maya".into(),
                    role: Role::Contributor,
                },
            )?
            .expect("invitation");
        let maya = team.redeem(&invite)?;
        let room = Room::Channel("general".into());
        let post = |team: &mut Store, reply| {
            team.apply(
                &owner,
                Command::Post {
                    send_id: SendId::generate(),
                    room: room.clone(),
                    reply,
                    body: "Update".into(),
                    file: None,
                },
            )?;
            team.revision(&owner)
        };
        let unread = |view: &View| {
            let is_unread = views::is_unread(view);
            view.posts
                .iter()
                .filter(|post| is_unread(post))
                .map(|post| post.id)
                .collect::<Vec<_>>()
        };
        let read = |team: &mut Store, page: Page| {
            let mut view = team.view(&maya)?;
            team.apply(
                &maya,
                page.read_command(&view).expect("unread conversation"),
            )?;
            view.reconcile(team.changes(&maya, view.revision)?);
            assert_eq!(view, team.view(&maya)?);
            assert!(page.read_command(&view).is_none());
            Ok::<_, String>(unread(&view))
        };
        let first = post(&mut team, None)?;
        let second = post(&mut team, None)?;
        let earlier = post(&mut team, Some(first))?;
        let third = post(&mut team, None)?;
        let reply = post(&mut team, Some(second))?;
        let later = post(&mut team, Some(first))?;
        assert_eq!(
            read(&mut team, Page::Thread(second))?,
            [first, earlier, third, later]
        );
        assert_eq!(read(&mut team, Page::Room(room.clone()))?, [earlier, later]);
        let mut team = Store::open(&path)?;
        let view = team.view(&maya)?;
        assert_eq!(unread(&view), [earlier, later]);
        assert!(Page::Activity(Some(reply)).read_command(&view).is_none());
        assert!(read(&mut team, Page::Thread(first))?.is_empty());
        post(&mut team, Some(second))?;
        assert!(read(&mut team, Page::Activity(Some(reply)))?.is_empty());
        Ok(())
    }

    #[test]
    fn resubmitting_an_unconfirmed_draft_reuses_only_that_send() -> Result<(), String> {
        let profile = tempfile::tempdir().map_err(|e| e.to_string())?;
        let (mut team, owner) = Store::create(&profile.path().join("team"), "Studio", "Ava", None)?;
        let mut draft = Outbox::default();
        let room = Room::Channel("general".into());
        let mut send = |draft: &mut Outbox, body: &str| {
            let command = draft.post(room.clone(), None, body);
            team.apply(&owner, command)?;
            Ok::<_, String>(team.view(&owner)?.posts.len())
        };
        assert_eq!(send(&mut draft, "Hello")?, 1);
        assert_eq!(send(&mut draft, "Hello")?, 1);
        assert_eq!(send(&mut draft, "Edit")?, 2);
        draft = Outbox::default();
        assert_eq!(send(&mut draft, "Edit")?, 3);
        Ok(())
    }
}
