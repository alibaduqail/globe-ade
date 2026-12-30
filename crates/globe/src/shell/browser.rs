//! The preview runs in a separate WebKit app. Only the native controls own these
//! pipes. A web page never gets a script message handler or access to the shell.
use super::{
    Shell,
    renders::Viewer,
    shortcuts::preview::{self as shortcuts, BrowserBinding, BrowserCommand},
};
use crate::{chat::Chat, pictures};
use async_channel::{Receiver, Sender, bounded};
use globe_engine::engine::cli::renders::Preview;
use gpui::{App, Context, Entity, Window};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::{self, BufReader, BufWriter, Read, Write},
    path::PathBuf,
    process::Child,
    sync::mpsc::SyncSender,
    thread,
};

use globe_engine::engine::cli::browser as actions;
mod control;
mod incoming;
#[cfg(target_os = "linux")]
mod linux;
mod pulls;
mod side_chat;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Browser {
    commands: Option<Sender<Request>>,
    windows: HashSet<String>,
    visuals: std::collections::HashMap<gpui::EntityId, String>,
    pub(super) desktop_urls: Vec<incoming::Incoming>,
    pull_lookup: Option<gpui::Task<()>>,
    pending: Option<control::Pending>,
    opening: bool,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Request {
    Shortcuts {
        bindings: Vec<BrowserBinding>,
    },
    Shortcut {
        thread: String,
        command: BrowserCommand,
    },
    External {
        thread: String,
        title: String,
        maximize: bool,
        urls: Vec<String>,
    },
    Open {
        thread: String,
        title: String,
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        approval: Option<control::ApprovedOpen>,
    },
    Preview {
        thread: String,
        id: String,
        action: actions::Action,
        #[serde(rename = "tabId", skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    HtmlPreview {
        thread: String,
        id: String,
        document: String,
        width: u16,
        appearance: Option<String>,
    },
    HtmlRender {
        thread: String,
        title: String,
        document: String,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        interactive: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        selection: Option<String>,
    },
    Notice {
        thread: String,
        message: &'static str,
    },
}

struct Attachment {
    thread: String,
    text: String,
    png: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VisualSelection {
    thread: String,
    visual: String,
    text: String,
}

enum Event {
    Attach(Attachment),
    Selection(VisualSelection),
    Failed(&'static str),
    Window {
        thread: String,
        open: bool,
    },
    Reply {
        id: String,
        result: Result<Value, String>,
    },
}

impl Browser {
    pub(super) fn has_window(&self, thread: &str) -> bool {
        self.windows.contains(thread)
    }

    fn window_changed(&mut self, thread: String, open: bool) {
        if open {
            self.windows.insert(thread);
        } else {
            self.windows.remove(&thread);
        }
    }
}

fn agent_browser_access() -> Result<(), String> {
    use globe_core::policy::{Capability, current};
    let policy = current();
    policy.require(Capability::LocalBrowser)?;
    policy.require(Capability::AgentBrowserAccess)
}

impl Shell {
    pub(super) fn refresh_browser_shortcuts(&mut self, cx: &App) {
        if let Some(send) = &self.browser.commands
            && send
                .try_send(Request::Shortcuts {
                    bindings: shortcuts::bindings(cx),
                })
                .is_err()
        {
            self.error = Some("Browser shortcuts couldn’t update. Reload shortcuts to retry.");
        }
    }

    pub(super) fn browser_command(
        &mut self,
        command: BrowserCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.local_browser_allowed(cx) {
            return;
        }
        let Some(chat) = self.browser_chat(window, cx) else {
            self.error = Some("Open a local chat to preview a page.");
            cx.notify();
            return;
        };
        let thread = chat.read(cx).id().to_owned();
        if !self.browser.has_window(&thread) {
            if command == BrowserCommand::Toggle {
                self.open_browser(None, window, cx);
            }
            return;
        }
        if let Err(reason) = self.send_browser(Request::Shortcut { thread, command }, window, cx) {
            self.error = Some(reason);
            cx.notify();
        }
    }

    fn browser_chat(&self, window: &Window, cx: &App) -> Option<Entity<Chat>> {
        if self.welcome.is_some()
            || self.panel.is_some()
            || self.question.is_some()
            || self.reviewing_prompt_link()
            || self.overlaid()
            || self.server_view().is_some()
        {
            return None;
        }
        let space = self.spaces.get(self.active)?;
        space.threads.get(space.selected)?;
        self.chat_in_front(window, cx)
    }

    fn local_browser_allowed(&mut self, cx: &mut Context<Self>) -> bool {
        if !globe_core::policy::current().allows(globe_core::policy::Capability::LocalBrowser) {
            self.error = Some("Managed policy disables local browsing.");
            cx.notify();
            return false;
        }
        true
    }

    pub(crate) fn accepts_browser_url(value: &str) -> bool {
        incoming::address(value).is_some()
    }

    pub(crate) fn open_browser_urls(
        &mut self,
        urls: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.local_browser_allowed(cx) {
            return;
        }
        let room = 8 - self.browser.desktop_urls.len();
        self.browser.desktop_urls.extend(
            urls.into_iter()
                .filter_map(|value| incoming::Incoming::read(&value))
                .take(room),
        );
        self.resume_browser_urls(window, cx);
    }

    pub(super) fn resume_browser_urls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.desktop_urls_ready(cx) {
            return;
        }
        if self.pull_request_links_open_in_app
            && let [link] = self.browser.desktop_urls.as_mut_slice()
            && let Some(pull) = link.pull.take()
        {
            self.lookup_desktop_pull(pull, window, cx);
            return;
        }
        self.open_desktop_pages(window, cx);
    }

    fn desktop_urls_ready(&mut self, cx: &mut Context<Self>) -> bool {
        if self.browser.desktop_urls.is_empty()
            || self.browser.pull_lookup.is_some()
            || self.reviewing_prompt_link()
            || self.making_scratch
        {
            return false;
        }
        if self.question.is_some()
            || self.editor.is_some()
            || self.importing.is_some()
            || self.new_project.is_some()
            || self.browser.opening
        {
            self.browser.desktop_urls.clear();
            self.error = Some("Finish the current action, then open the link again.");
            cx.notify();
            return false;
        }
        true
    }

    fn open_desktop_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self.browser_chat(window, cx)
            && self.browser.has_window(chat.read(cx).id())
        {
            self.open_desktop_tabs(chat, false, window, cx);
            return;
        }
        if self.server_view().is_some() {
            self.switch_environment(window, cx);
            if self.server_view().is_some() {
                self.browser.desktop_urls.clear();
                return;
            }
        }
        self.new_scratch_then(None, window, cx, |shell, window, cx| {
            let chat = shell.focused_chat(window, cx);
            shell.open_desktop_tabs(chat, true, window, cx);
        });
    }

    fn open_desktop_tabs(
        &mut self,
        chat: Entity<Chat>,
        maximize: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = chat.read(cx);
        let request = Request::External {
            thread: chat.id().to_owned(),
            title: chat.summary().title.chars().take(100).collect(),
            maximize,
            urls: self
                .browser
                .desktop_urls
                .drain(..)
                .map(|link| link.address)
                .collect(),
        };
        if let Err(reason) = self.send_browser(request, window, cx) {
            self.error = Some(reason);
            cx.notify();
        }
    }

    pub(super) fn open_browser(
        &mut self,
        url: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.local_browser_allowed(cx) {
            return;
        }
        let Some(chat) = self.browser_chat(window, cx) else {
            self.error = Some("Open a local chat to preview a page.");
            cx.notify();
            return;
        };
        if url.is_some_and(|address| address.len() > 8192) {
            self.error = Some("That address is too long to preview.");
            cx.notify();
            return;
        }
        #[cfg(target_os = "linux")]
        if url.is_some_and(|address| !Self::accepts_browser_url(address)) {
            self.error = Some("Use an HTTP or HTTPS address without a username or password.");
            cx.notify();
            return;
        }
        let open = Request::Open {
            thread: chat.read(cx).id().to_owned(),
            title: chat.read(cx).summary().title.chars().take(100).collect(),
            url: url.map(str::to_owned),
            approval: None,
        };
        if let Err(reason) = self.send_browser(open, window, cx) {
            self.error = Some(reason);
            cx.notify();
        }
    }

    fn visual_title(&self, thread: &str, document: &str, cx: &App) -> Result<String, String> {
        if document.len() > 4 << 20 || document.trim().is_empty() {
            return Err("A visual must contain between 1 byte and 4 MiB of HTML.".into());
        }
        self.spaces
            .iter()
            .flat_map(|space| &space.threads)
            .find(|chat| chat.read(cx).id() == thread)
            .map(|chat| chat.read(cx).summary().title.chars().take(100).collect())
            .ok_or_else(|| "Open the local thread that owns this visual first.".into())
    }

    pub(super) fn render_html(
        &mut self,
        thread: String,
        document: String,
        viewer: Viewer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        globe_core::policy::current().require(globe_core::policy::Capability::LocalBrowser)?;
        let title = self.visual_title(&thread, &document, cx)?;
        let owner = self
            .current_render_chat(cx)
            .filter(|chat| chat.read(cx).id() == thread)
            .ok_or("Open this visual in its original thread first.")?;
        let selection = (matches!(viewer, Viewer::Static) && owner.read(cx).can_start_side_chat())
            .then(|| uuid::Uuid::new_v4().to_string());
        self.send_browser(
            Request::HtmlRender {
                thread,
                title,
                document,
                interactive: matches!(viewer, Viewer::Interactive),
                selection: selection.clone(),
            },
            window,
            cx,
        )
        .map_err(str::to_owned)?;
        let pane = owner.entity_id();
        if let Some(key) = selection {
            self.browser.visuals.insert(pane, key);
        } else {
            self.browser.visuals.remove(&pane);
        }
        Ok(())
    }

    pub(super) fn preview_html(
        &mut self,
        thread: String,
        preview: Preview,
        reply: SyncSender<Result<Value, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(reason) = agent_browser_access() {
            let _ = reply.try_send(Err(reason));
            return;
        }
        let Preview {
            document,
            width,
            appearance,
        } = preview;
        if !(240..=1600).contains(&width)
            || !matches!(appearance.as_deref(), None | Some("dark" | "light"))
        {
            let _ = reply.try_send(Err(
                "Choose a width of 240–1600 pixels and light or dark appearance.".into(),
            ));
            return;
        }
        if let Err(reason) = self.visual_title(&thread, &document, cx) {
            let _ = reply.try_send(Err(reason));
            return;
        }
        self.browser_query(
            reply,
            |id| Request::HtmlPreview {
                thread,
                id,
                document,
                width,
                appearance,
            },
            window,
            cx,
        );
    }

    fn send_browser(
        &mut self,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.browser.commands.is_none() {
            let profile = self
                .preferences
                .as_deref()
                .and_then(|p| p.parent())
                .map(|dir| dir.join("Browser"));
            let (send, commands) = bounded(8);
            let (events, receive) = bounded(2);
            if thread::Builder::new()
                .name("Globe browser".into())
                .spawn(move || {
                    if let Err(reason) = run(profile, commands, &events) {
                        let _ = events.send_blocking(Event::Failed(reason));
                    }
                })
                .is_err()
            {
                return Err("Globe couldn’t start a browser process.");
            }
            self.browser.commands = Some(send);
            self.refresh_browser_shortcuts(cx);
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    let event = receive.recv().await;
                    let closed = matches!(&event, Err(_) | Ok(Event::Failed(_)));
                    let result = this.update_in(cx, |shell, window, cx| match event {
                        Ok(Event::Attach(attachment)) => {
                            let thread = attachment.thread.clone();
                            let message = shell
                                .attach_preview(attachment, window, cx)
                                .err()
                                .unwrap_or(
                                    "Sent to your draft. Review it in Globe before sending.",
                                );
                            if let Some(send) = &shell.browser.commands {
                                let _ = send.try_send(Request::Notice { thread, message });
                            }
                        }
                        Ok(Event::Selection(selection)) => {
                            if let Err(reason) = shell.quote_visual(selection, window, cx) {
                                shell.error = Some(reason);
                                cx.notify();
                            }
                        }
                        Ok(Event::Failed(reason)) => {
                            shell.browser.disconnected(reason);
                            shell.error = Some(reason);
                            shell.sidebar_collapsed = false;
                            cx.notify();
                        }
                        Ok(Event::Window { thread, open }) => {
                            shell.browser.window_changed(thread, open)
                        }
                        Ok(Event::Reply { id, result }) => shell.browser.reply(&id, result),
                        Err(_) => shell.browser.disconnected("The browser closed."),
                    });
                    if closed || result.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        if self
            .browser
            .commands
            .as_ref()
            .is_none_or(|send| send.try_send(request).is_err())
        {
            return Err("The browser is busy. Try again in a moment.");
        }
        Ok(())
    }

    fn attach_preview(
        &self,
        attachment: Attachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let chat = self
            .browser_chat(window, cx)
            .filter(|chat| chat.read(cx).id() == attachment.thread)
            .ok_or("Return to the chat that opened this tab and try again.")?;
        let draft = chat
            .read(cx)
            .stash_draft(cx)
            .map_err(|_| "Finish the current request or draft update and try again.")?;
        if !attachment.png.is_empty() && !pictures::room_for_image(&draft.pictures) {
            return Err("Remove an attachment from your draft and try again.");
        }
        chat.update(cx, |chat, cx| {
            if !attachment.text.is_empty() {
                chat.append_draft(&attachment.text, window, cx);
            }
            if !attachment.png.is_empty() {
                chat.add_pictures(vec![pictures::Origin::Copied(attachment.png)], window, cx);
            }
            chat.focus_draft(window, cx);
        });
        cx.activate(true);
        window.activate_window();
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn helper() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let bin = executable.parent()?;
    let folder = if bin.ends_with("Contents/MacOS") {
        bin.parent()?.join("Helpers")
    } else {
        bin.to_owned()
    };
    Some(folder.join("Globe Browser.app/Contents/MacOS/Globe Browser"))
}

#[cfg(target_os = "macos")]
fn launch(profile: Option<PathBuf>) -> Result<(Child, impl Read), &'static str> {
    use std::{env, process::Command};

    let mut process = Command::new(helper().ok_or("Globe couldn’t locate its browser.")?);
    process
        .env_clear()
        .current_dir("/")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for name in [
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "TMPDIR",
        "__CF_USER_TEXT_ENCODING",
    ] {
        if let Some(value) = env::var_os(name) {
            process.env(name, value);
        }
    }
    if let Some(profile) = profile {
        process.env("GLOBE_BROWSER_DATA_DIR", profile);
    }
    globe_core::process::companion(process)
        .map_err(|_| "Globe Browser is missing. Rebuild the macOS app with scripts/bundle.sh.")
}

#[cfg(target_os = "linux")]
fn launch(_profile: Option<PathBuf>) -> Result<(Child, impl Read), &'static str> {
    globe_core::process::companion(linux::command()).map_err(|_| linux::MISSING)
}

fn run(
    profile: Option<PathBuf>,
    commands: Receiver<Request>,
    events: &Sender<Event>,
) -> Result<(), &'static str> {
    let (mut child, output) = launch(profile)?;
    let connected = (|| -> io::Result<()> {
        let mut input = BufWriter::new(child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?);
        let mut output = BufReader::new(output);
        thread::Builder::new()
            .name("Browser commands".into())
            .spawn(move || {
                while let Ok(request) = commands.recv_blocking() {
                    if serde_json::to_writer(&mut input, &request).is_err()
                        || input.write_all(b"\n").and_then(|()| input.flush()).is_err()
                    {
                        break;
                    }
                }
            })?;
        while let Some(event) = read_event(&mut output)? {
            events
                .send_blocking(event)
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(())
    })();
    let status = if connected.is_err() {
        globe_core::process::stop_group(&mut child)
    } else {
        child.wait()
    };
    #[cfg(target_os = "linux")]
    match status
        .as_ref()
        .ok()
        .and_then(std::process::ExitStatus::code)
    {
        Some(78) => return Err(linux::MISSING),
        Some(69) => return Err("Open Globe from a graphical Linux desktop to use the browser."),
        _ => {}
    }
    if connected.is_err() || !status.is_ok_and(|status| status.success()) {
        return Err("The browser closed unexpectedly. Reopen it from the chat to try again.");
    }
    Ok(())
}

// A big-endian header length, UTF-8 JSON, and optional PNG or JSON bytes. Never open a
// filename supplied by the helper or let a large snapshot block the UI thread.
fn read_event(input: &mut impl Read) -> io::Result<Option<Event>> {
    #[derive(Deserialize)]
    #[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
    enum Header {
        Selection(VisualSelection),
        Window {
            thread: String,
            open: bool,
        },
        Attach {
            thread: String,
            text: String,
            length: usize,
        },
        Reply {
            id: String,
            error: Option<String>,
            length: usize,
        },
    }
    let mut size = [0; 4];
    if input.read(&mut size[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut size[1..])?;
    let length = u32::from_be_bytes(size) as usize;
    if !(1..=32768).contains(&length) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut header = vec![0; length];
    input.read_exact(&mut header)?;
    let (thread, text, length) = match serde_json::from_slice(&header)? {
        Header::Selection(selection) => {
            if !(1..=512).contains(&selection.thread.len())
                || uuid::Uuid::try_parse(&selection.visual).is_err()
                || selection.text.len() > 16 << 10
                || selection.text.trim().is_empty()
                || selection
                    .text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Some(Event::Selection(selection)));
        }
        Header::Window { thread, open } => {
            if thread.is_empty() || thread.len() > 512 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Some(Event::Window { thread, open }));
        }
        Header::Attach {
            thread,
            text,
            length,
        } => (thread, text, length),
        Header::Reply { id, error, length } => {
            if id.len() > 64 || length > 6 << 20 || (length == 0) != error.is_some() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let result = if let Some(error) = error {
                Err(error)
            } else {
                let mut body = vec![0; length];
                input.read_exact(&mut body)?;
                let value: Value = serde_json::from_slice(&body)?;
                if !value.is_object()
                    || (length > 1 << 20 && value.get("png").and_then(Value::as_str).is_none())
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(value)
            };
            return Ok(Some(Event::Reply { id, result }));
        }
    };
    if thread.is_empty()
        || thread.len() > 512
        || text.len() > 16384
        || length > 16 << 20
        || (length == 0 && text.trim().is_empty())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut png = vec![0; length];
    input.read_exact(&mut png)?;
    if length > 0 && !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(Event::Attach(Attachment { thread, text, png })))
}
