// `terminal.rs` includes this file in the adapter that gpui-rio makes. A child
// module there reaches the parts of `Terminal` that have no accessor, so Globe
// needs no changed copy of the crate for them.
use super::*;
use crate::terminal::find::{Direction as Step, Matches};
use crate::terminal::menu::Selected;
use rio_vt::{
    corcovado::channel::{Receiver, channel},
    crosswords::{grid::Dimensions, square::LineLength},
    performer::handler::Processor,
    teletypewriter::{ChildTerminator, ProcessReadWrite, Pty, create_pty_with_spawn},
};
use rustix::process::Pid;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    os::fd::OwnedFd,
};

type Grid = Arc<FairMutex<Crosswords<Listener>>>;

/// What one program needs to start on a terminal.
pub(crate) struct Program {
    pub path: String,
    pub args: Vec<String>,
    pub folder: std::path::PathBuf,
    pub variables: Vec<(String, String)>,
}

impl Program {
    /// Makes it the leader of a session and of a process group of its own.
    fn start(self, size: WindowSize) -> io::Result<(Pty, Pid)> {
        let folder = self.folder.into_os_string().into_string();
        let folder =
            folder.map_err(|_| io::Error::other("The folder’s name is not valid UTF-8."))?;
        let mut variables = vec![
            // Every system has a description of this one.
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
        ];
        variables.extend(self.variables);
        let WindowSize {
            rows,
            cols,
            width,
            height,
        } = size;
        let folder = Some(folder);
        let mut args = self.args;
        let program = globe_core::credentials::terminal(&self.path, &mut args, &mut variables);
        let variables = Some(variables);
        let pty = create_pty_with_spawn(
            Some(program),
            args,
            &folder,
            variables,
            cols,
            rows,
            width,
            height,
        )?;
        let pid = Pid::from_raw(*pty.child.pid).expect("a started program has an id");
        Ok((pty, pid))
    }
}

/// The shell of a terminal, to ask whether it runs something.
pub(crate) struct Shell {
    tty: OwnedFd,
    pid: Pid,
    terminator: ChildTerminator,
}

impl Drop for Shell {
    fn drop(&mut self) {
        // GPUI may retain the last rendered frame. Start shutdown immediately,
        // leaving escalation and reaping to the PTY worker.
        let _ = self.terminator.hangup();
    }
}

impl Shell {
    /// Whether a program the shell started has the keyboard.
    pub fn busy(&self) -> bool {
        rustix::termios::tcgetpgrp(&self.tty).is_ok_and(|front| front != self.pid)
    }
}

/// The far end of a [`Terminal`] whose program Globe watches itself. Its owner
/// calls [`Feed::pump`] from a thread of its own until the program has ended.
pub(crate) struct Feed {
    grid: Grid,
    listener: Listener,
    parser: Processor,
    theme: TerminalTheme,
    asked: mpsc::Receiver<RioEvent>,
    typed: Receiver<Msg>,
    unsent: VecDeque<u8>,
    size: WindowSize,
    changed: async_channel::Sender<()>,
    /// Lines above the screen when the output was last searched for an address.
    seen: usize,
    address: Address,
}

/// Where a server on this computer said that it can be reached, once it did.
pub(crate) type Address = Arc<std::sync::OnceLock<String>>;

#[derive(Debug, PartialEq)]
pub(crate) enum Pumped {
    Some,
    Nothing,
    /// No program has the terminal open any more.
    HungUp,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.listener.alive.store(false, Ordering::Release);
    }
}

fn grid(lines: usize) -> (Grid, Listener, mpsc::Receiver<RioEvent>) {
    let (events, asked) = mpsc::channel();
    let listener = Listener {
        dirty: Arc::new(AtomicBool::new(true)),
        alive: Arc::new(AtomicBool::new(true)),
        events,
    };
    let grid = Crosswords::new(
        CrosswordsSize::new(80, 24),
        CursorShape::Block,
        listener.clone(),
        WindowId::from(0),
        0,
        lines,
    );
    (Arc::new(FairMutex::new(grid)), listener, asked)
}

fn answer(event: RioEvent, grid: &Grid, theme: TerminalTheme, size: WindowSize) -> Option<Vec<u8>> {
    let text = match event {
        RioEvent::PtyWrite(_, text) => text,
        RioEvent::ColorRequest(_, index, format) => {
            format(resolve_index(&grid.lock(), theme, index))
        }
        RioEvent::TextAreaSizeRequest(_, format) => format(size),
        _ => return None,
    };
    Some(text.into_bytes())
}

impl Feed {
    pub fn new(theme: TerminalTheme, lines: usize) -> (Self, Source) {
        let (grid, listener, asked) = grid(lines);
        let (sender, typed) = channel();
        let (changed, change) = async_channel::bounded(1);
        let source = Source {
            grid: grid.clone(),
            alive: listener.alive.clone(),
            sender,
            change,
            address: Address::default(),
        };
        let feed = Self {
            grid,
            listener,
            parser: Processor::default(),
            theme,
            asked,
            typed,
            unsent: VecDeque::new(),
            size: WindowSize {
                rows: 24,
                cols: 80,
                ..Default::default()
            },
            changed,
            seen: 0,
            address: source.address.clone(),
        };
        (feed, source)
    }

    /// A remote PTY can paint the grid but cannot request anything from this host.
    pub(crate) fn remote_output(&mut self, text: &str) {
        let mut grid = self.grid.lock();
        for bytes in text.as_bytes().chunks(8192) {
            self.parser.advance(&mut *grid, bytes);
            while self.asked.try_recv().is_ok() {}
        }
        drop(grid);
        let _ = self.changed.try_send(());
    }

    pub(crate) fn remote_clear(&mut self) {
        // Match T3's clearOutput. The live shell still expects its input modes.
        self.parser = Processor::default();
        self.remote_output("\x1b[H\x1b[2J\x1b[3J");
    }

    pub(crate) fn user_message(&self) -> Option<Msg> {
        self.typed.try_recv().ok()
    }

    pub fn start(&mut self, program: Program) -> io::Result<(Pty, Pid)> {
        self.take_input();
        program.start(self.size)
    }

    /// The last size, if the window has a new one.
    fn take_input(&mut self) -> Option<WindowSize> {
        let mut size = None;
        while let Ok(message) = self.typed.try_recv() {
            match message {
                Msg::Input(bytes) => self.unsent.extend(bytes.iter()),
                Msg::Resize(new) => size = Some(new),
                Msg::Shutdown => {}
            }
        }
        self.size = size.unwrap_or(self.size);
        size
    }

    /// Passes on what was typed and what the program wrote, and never waits.
    pub fn pump(&mut self, pty: &mut Pty) -> io::Result<Pumped> {
        if let Some(size) = self.take_input() {
            let _ = pty.set_winsize(size.into());
        }
        while let Ok(event) = self.asked.try_recv() {
            let reply = answer(event, &self.grid, self.theme, self.size);
            self.unsent.extend(reply.into_iter().flatten());
        }
        // What doesn't fit goes next time, and nobody reads it after a hang-up.
        let next = self.unsent.as_slices().0;
        if !next.is_empty()
            && let Ok(sent) = pty.writer().write(next)
        {
            self.unsent.drain(..sent);
        }
        let mut buffer = [0; 8192];
        let count = match pty.reader().read(&mut buffer) {
            Ok(0) => return Ok(Pumped::HungUp),
            Ok(count) => count,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(Pumped::Nothing),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(Pumped::Some),
            // Linux says that the other side is closed with this error.
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                return Ok(Pumped::HungUp);
            }
            Err(e) => return Err(e),
        };
        let mut grid = self.grid.lock();
        self.parser.advance(&mut *grid, &buffer[..count]);
        if self.address.get().is_none() {
            // A program can color part of an address, so only the text on the
            // grid has it in one piece.
            let above = grid.history_size();
            let first = Line(-(above.saturating_sub(self.seen) as i32));
            let last = Pos::new(grid.bottommost_line(), grid.last_column());
            let text = grid.bounds_to_string(Pos::new(first, Column(0)), last);
            if let Some(address) = local_address(&text) {
                let _ = self.address.set(address);
            }
            self.seen = above;
        }
        drop(grid);
        let _ = self.changed.try_send(());
        Ok(Pumped::Some)
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        all_text(&self.grid.lock())
    }
}

/// What a [`Terminal`] shows and where its keys go.
pub(crate) struct Source {
    grid: Grid,
    alive: Arc<AtomicBool>,
    sender: Sender<Msg>,
    change: async_channel::Receiver<()>,
    pub address: Address,
}

fn all_text(grid: &Crosswords<Listener>) -> String {
    let first = Pos::new(Line(-(grid.history_size() as i32)), Column(0));
    let last = Pos::new(grid.bottommost_line(), grid.last_column());
    grid.bounds_to_string(first, last)
}

impl Terminal {
    fn build(
        grid: Grid,
        sender: Sender<Msg>,
        alive: Arc<AtomicBool>,
        style: TerminalStyle,
        poll: Task<()>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            grid,
            sender,
            alive,
            focus: cx.focus_handle(),
            style,
            visible: true,
            bounds: Bounds::default(),
            cell: size(px(8.), px(18.)),
            selecting: false,
            scroll_delta: 0.,
            marked: MarkedText::default(),
            _poll: poll,
        }
    }

    pub(crate) fn watch(source: Source, style: TerminalStyle, cx: &mut App) -> Entity<Self> {
        let Source {
            grid,
            alive,
            sender,
            change,
            address: _,
        } = source;
        cx.new(|cx: &mut Context<Self>| {
            let poll = cx.spawn(async move |this, cx| {
                loop {
                    let ended = change.recv().await.is_err();
                    if this.update(cx, |_, cx| cx.notify()).is_err() || ended {
                        break;
                    }
                    // One frame, however much a program writes.
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                }
            });
            Self::build(grid, sender, alive, style, poll, cx)
        })
    }

    /// As `spawn`, and tells which program the shell is.
    pub(crate) fn shell(
        program: Program,
        style: TerminalStyle,
        cx: &mut App,
    ) -> anyhow::Result<(Entity<Self>, Shell)> {
        let (grid, listener, asked) = grid(5_000);
        let size = WindowSize {
            rows: 24,
            cols: 80,
            ..Default::default()
        };
        let (mut pty, pid) = program.start(size)?;
        let shell = Shell {
            tty: pty.reader().try_clone()?.into(),
            pid,
            terminator: pty.child.terminator(),
        };
        let machine = Machine::new(grid.clone(), pty, listener.clone(), WindowId::from(0), 0)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let sender = machine.channel();
        // Drop the machine when the worker ends, so that its terminal is closed.
        drop(machine.spawn());
        let terminal = cx.new(|cx: &mut Context<Self>| {
            let alive = listener.alive.clone();
            let poll = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    let alive = this.update(cx, |this, cx| {
                        for event in asked.try_iter() {
                            let reply = answer(event, &this.grid, this.style.theme, this.size());
                            if let Some(reply) = reply {
                                this.write(reply);
                            }
                        }
                        if listener.dirty.swap(false, Ordering::AcqRel) {
                            cx.notify();
                        }
                        this.is_alive()
                    });
                    if !alive.unwrap_or(false) {
                        break;
                    }
                }
            });
            Self::build(grid, sender, alive, style, poll, cx)
        });
        Ok((terminal, shell))
    }

    fn size(&self) -> WindowSize {
        let grid = self.grid.lock();
        WindowSize {
            rows: grid.screen_lines() as u16,
            cols: grid.columns() as u16,
            width: f32::from(self.bounds.size.width) as u16,
            height: f32::from(self.bounds.size.height) as u16,
        }
    }

    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn clear_prompt(&mut self, cx: &mut Context<Self>) {
        self.input("\x0c", false, cx);
    }

    pub(crate) fn prompt_key(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let command = cx.platform_info().is_mac() && key.modifiers == Modifiers::command();
        let option = key.modifiers == Modifiers::alt();
        let input = match key.key.as_str() {
            "left" if option => "\x1bb",
            "right" if option => "\x1bf",
            "left" if command => "\x01",
            "right" if command => "\x05",
            "backspace" if command => "\x15",
            _ => return,
        };
        // In an editor or pager, modified arrows are the application's own keys.
        if self.grid.lock().mode().contains(Mode::ALT_SCREEN) {
            return;
        }
        self.input(input, false, cx);
        cx.stop_propagation();
    }

    pub(crate) fn text(&self) -> String {
        all_text(&self.grid.lock())
    }

    #[cfg(test)]
    pub(crate) fn text_size(&self) -> f32 {
        self.style.font_size
    }

    pub(crate) fn set_text_size(&mut self, size: f32) {
        self.style.font_size = size;
    }

    /// Whether the user is reading above the end.
    pub(crate) fn scrolled_up(&self) -> bool {
        self.grid.lock().display_offset() > 0
    }

    /// Paints characters again that can hardly be told from what is behind them,
    /// such as the usual light text on a green bar. Call it after the terminal
    /// has painted itself.
    pub(crate) fn paint_readable(&self, window: &mut Window, cx: &mut App) {
        let grid = self.grid.lock();
        let family = terminal_font_family(self.style.font_family.clone().into(), cx);
        let selection = grid.selection.as_ref();
        let selection = selection.and_then(|selection| selection.to_range(&*grid));
        let (cursor, offset) = (grid.cursor(), grid.display_offset() as i32);
        for row in 0..grid.screen_lines() {
            for col in 0..grid.columns() {
                let pos = Pos::new(Line(row as i32 - offset), Column(col));
                let square = grid.grid[pos];
                let style = grid.grid.style_of(&square);
                let blank = matches!(square.c(), ' ' | '\0') || square.wide() == Wide::Spacer;
                if blank || style.flags.contains(StyleFlags::HIDDEN) {
                    continue;
                }
                let mut fg = resolve_color(&grid, self.style.theme, style.fg);
                let mut bg = resolve_color(&grid, self.style.theme, style.bg);
                if style.flags.contains(StyleFlags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if style.flags.contains(StyleFlags::DIM) {
                    fg = fg * 0.66;
                }
                let selected = selection.as_ref().is_some_and(|range| range.contains(pos));
                if selected || (cursor.pos == pos && offset == 0) {
                    continue;
                }
                let Some(ink) = readable(fg, bg) else {
                    continue;
                };
                let origin =
                    self.bounds.origin + point(self.cell.width * col, self.cell.height * row);
                let cells = if square.wide() == Wide::Wide { 2. } else { 1. };
                let room = Bounds::new(origin, size(self.cell.width * cells, self.cell.height));
                window.paint_quad(fill(room, rgb_color(bg)));
                let mut font = font(family.clone());
                if style.flags.contains(StyleFlags::BOLD) {
                    font.weight = FontWeight::BOLD;
                }
                if style.flags.contains(StyleFlags::ITALIC) {
                    font.style = FontStyle::Italic;
                }
                let text: String = grid.grid.cell_text(pos).collect();
                let underlined = style.flags.intersects(StyleFlags::ALL_UNDERLINES);
                let run = TextRun {
                    len: text.len(),
                    font,
                    color: rgb_color(ink),
                    background_color: None,
                    underline: underlined.then_some(UnderlineStyle {
                        color: Some(rgb_color(ink)),
                        thickness: px(1.),
                        wavy: style.flags.contains(StyleFlags::UNDERCURL),
                    }),
                    strikethrough: None,
                };
                let size = px(self.style.font_size);
                let system = window.text_system();
                let line = system.shape_line(text.into(), size, &[run], None);
                let height = self.cell.height;
                let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
            }
        }
    }

    pub(crate) fn select_all_output(&mut self, cx: &mut Context<Self>) {
        let mut grid = self.grid.lock();
        let first = Pos::new(Line(-(grid.history_size() as i32)), Column(0));
        let last = Pos::new(grid.bottommost_line(), grid.last_column());
        let mut selection = Selection::new(SelectionType::Simple, first, Side::Left);
        selection.update(last, Side::Right);
        grid.selection = Some(selection);
        cx.notify();
    }

    pub(crate) fn select_at(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus(window, cx);
        let kind = if event.click_count == 2 {
            SelectionType::Semantic
        } else {
            SelectionType::Lines
        };
        let pos = self.position(event.position);
        self.grid.lock().selection = Some(Selection::new(kind, pos, Side::Left));
        self.selecting = true;
        cx.notify();
    }

    pub(in crate::terminal) fn selected_output(&self) -> Option<Selected> {
        let grid = self.grid.lock();
        let range = grid.selection.as_ref()?.to_range(&*grid)?;
        let text = grid
            .selection_to_string()
            .filter(|s| !s.trim().is_empty())?;
        // The copied text joins soft wraps. Count the selected screen rows for
        // the label, excluding empty rows before and after the actual text.
        let mut rows = (range.start.row.0..=range.end.row.0).filter(|&row| {
            let first = if row == range.start.row.0 {
                range.start.col.0
            } else {
                0
            };
            let last = if row == range.end.row.0 {
                range.end.col.0
            } else {
                grid.last_column().0
            };
            (first..=last).any(|col| !matches!(grid.grid[Line(row)][Column(col)].c(), '\0' | ' '))
        });
        let number = |row| (grid.history_size() as i32 + row + 1) as usize;
        let start = number(rows.next()?);
        let end = rows.next_back().map(number).unwrap_or(start);
        Some(Selected { text, start, end })
    }

    pub(crate) fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.is_alive()
            && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
        {
            self.input(&text, true, cx);
        }
    }

    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.grid.lock().selection = None;
        cx.notify();
    }

    pub(crate) fn go_to_end(&mut self, cx: &mut Context<Self>) {
        self.scroll_output(Scroll::Bottom, cx);
    }

    pub(crate) fn scroll_output(&mut self, direction: Scroll, cx: &mut Context<Self>) {
        self.grid.lock().scroll_display(direction);
        cx.notify();
    }

    /// Whether it has as many lines as it keeps, and dropped older ones.
    pub(crate) fn dropped_lines(&self, kept: usize) -> bool {
        let grid = self.grid.lock();
        grid.lines_evicted() > 0 && grid.history_size() >= kept
    }

    #[cfg(test)]
    pub(crate) fn place_of(&self, text: &str) -> Point<Pixels> {
        let grid = self.grid.lock();
        let end = grid.last_column();
        let row = (0..grid.screen_lines() as i32)
            .find(|row| {
                let line = Line(*row);
                let line = grid.bounds_to_string(Pos::new(line, Column(0)), Pos::new(line, end));
                line.starts_with(text)
            })
            .expect("the text is on screen");
        let middle = size(self.cell.width * 1.5, self.cell.height * (row as f32 + 0.5));
        self.bounds.origin + point(middle.width, middle.height)
    }

    /// An OSC 8 destination can differ from the words shown at the pointer.
    pub(in crate::terminal) fn link_at(&self, point: Point<Pixels>) -> Option<(String, bool)> {
        if !self.bounds.contains(&point) {
            return None;
        }
        let pos = self.position(point);
        let grid = self.grid.lock();
        if pos.row < grid.topmost_line()
            || pos.row > grid.bottommost_line()
            || pos.col > grid.last_column()
        {
            return None;
        }
        if let Some(link) = grid.cell_hyperlink(pos.row, pos.col) {
            return Some((link.uri().to_owned(), true));
        }
        // Text to the left would count as pressed otherwise, because the grid
        // leaves out blanks at the end of a line.
        if matches!(grid.grid[pos].c(), ' ' | '\0') {
            return None;
        }
        let last = grid.last_column();
        let wraps = |line: Line| grid.grid[line][last].wrapline();
        let top = Line(-(grid.history_size() as i32));
        let (mut from, mut to) = (pos.row, pos.row);
        while from > top && wraps(from - 1i32) {
            from -= 1i32;
        }
        while to < grid.bottommost_line() && wraps(to) {
            to += 1i32;
        }
        let from = Pos::new(from, Column(0));
        let before = grid.bounds_to_string(from, pos).len();
        link_around(&grid.bounds_to_string(from, Pos::new(to, last)), before)
            .map(|text| (text, false))
    }

    /// Gives the wheel to a full-screen program, which has no lines above it to
    /// show. False if there is none.
    pub(crate) fn wheel(&mut self, event: &ScrollEvent) -> bool {
        let mode = self.grid.lock().mode();
        let reports = mode.contains(Mode::SGR_MOUSE) && mode.intersects(Mode::MOUSE_MODE);
        if !reports && !mode.contains(Mode::ALT_SCREEN) {
            return false;
        }
        let delta = event.delta.pixel_delta(self.cell.height).y;
        self.scroll_delta += f32::from(delta) / f32::from(self.cell.height);
        let lines = self.scroll_delta.trunc();
        self.scroll_delta -= lines;
        let up = lines > 0.;
        let step = if reports {
            let at = self.position(event.position);
            let button = if up { 64 } else { 65 };
            format!("\x1b[<{button};{};{}M", at.col.0 + 1, at.row.0 + 1)
        } else {
            let key = if up { 'A' } else { 'B' };
            let start = if mode.contains(Mode::APP_CURSOR) {
                'O'
            } else {
                '['
            };
            format!("\x1b{start}{key}")
        };
        if lines != 0. {
            self.write(step.repeat(lines.abs() as usize).into_bytes());
        }
        true
    }
}

include!("search.rs");

fn luminance(color: ColorRgb) -> f32 {
    let part = |part: u8| {
        let part = f32::from(part) / 255.;
        if part <= 0.03928 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * part(color.r) + 0.7152 * part(color.g) + 0.0722 * part(color.b)
}

fn contrast(a: ColorRgb, b: ColorRgb) -> f32 {
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    a.max(b) / a.min(b)
}

/// The least contrast between a character and what is behind it, as other
/// terminals offer it.
const LEAST: f32 = 4.5;

/// `text` moved toward black or white until it can be read on `ground`. Nothing
/// if it can be read, or if it has the same color and is meant to be hidden.
fn readable(text: ColorRgb, ground: ColorRgb) -> Option<ColorRgb> {
    if text == ground || contrast(text, ground) >= LEAST {
        return None;
    }
    let (black, white) = (
        ColorRgb { r: 0, g: 0, b: 0 },
        ColorRgb {
            r: 255,
            g: 255,
            b: 255,
        },
    );
    let goal = if contrast(black, ground) > contrast(white, ground) {
        black
    } else {
        white
    };
    (1..=10)
        .map(|step| {
            let part = step as f32 / 10.;
            let mix = |from: u8, to: u8| {
                (f32::from(from) * (1. - part) + f32::from(to) * part).round() as u8
            };
            ColorRgb {
                r: mix(text.r, goal.r),
                g: mix(text.g, goal.g),
                b: mix(text.b, goal.b),
            }
        })
        .find(|color| contrast(*color, ground) >= LEAST)
}

/// Web addresses in `text`, without the punctuation that ends a sentence.
fn links(text: &str) -> impl Iterator<Item = (usize, &str)> {
    static LINK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i:https?)://[^\s\p{Cc}\p{Cf}<>"'`{}|\\^]+"#)
            .expect("a valid pattern")
    });
    LINK.find_iter(text).map(|found| {
        let mut link = found.as_str();
        while let Some(last) = link.chars().next_back() {
            let extra = match last {
                '.' | ',' | ';' | ':' | '!' | '?' | '…' => true,
                ')' => !link.contains('('),
                ']' => !link.contains('['),
                _ => false,
            };
            if !extra {
                break;
            }
            link = &link[..link.len() - last.len_utf8()];
        }
        (found.start(), link)
    })
}

/// The address in `text` that has the character which ends at byte `end`.
fn link_around(text: &str, end: usize) -> Option<String> {
    links(text)
        .find(|(start, link)| *start < end && end <= start + link.len())
        .map(|(_, link)| link.to_owned())
        .or_else(|| crate::terminal::links::file_around(text, end))
}

/// The first address in `text` that can only lead to this computer.
fn local_address(text: &str) -> Option<String> {
    links(text)
        .map(|(_, link)| link)
        .find(|link| {
            let rest = link.split_once("://").map_or("", |(_, rest)| rest);
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            // A name and an @ in front of the host fail this too.
            ["localhost", "127.0.0.1", "[::1]"].iter().any(|own| {
                host.strip_prefix(own).is_some_and(|port| {
                    port.is_empty()
                        || port
                            .strip_prefix(':')
                            .is_some_and(|port| port.parse::<u16>().is_ok())
                })
            })
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{Feed, LEAST, Terminal, contrast, link_around, local_address, readable};
    use crate::{terminal::style, ui};
    use gpui::{EntityInputHandler, TestAppContext};

    #[gpui::test]
    fn marked_text_keeps_the_utf16_selection(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        cx.add_empty_window().update(|window, cx| {
            let style = style(ui::CARD, cx);
            let (mut feed, source) = Feed::new(style.theme, 0);
            let terminal = Terminal::watch(source, style, cx);
            terminal.update(cx, |term, cx| {
                let text = "🌏かな";
                for (selection, expected) in [
                    (Some(2..3), 2..3),
                    (Some(2..2), 2..2),
                    (Some(2..8), 4..4),
                    (None, 4..4),
                ] {
                    term.replace_and_mark_text_in_range(None, text, selection, window, cx);
                    assert_eq!(term.marked_text_range(window, cx), Some(0..4));
                    let selected = term.selected_text_range(false, window, cx).unwrap();
                    assert_eq!(selected.range, expected);
                }
                term.unmark_text(window, cx);
                assert_eq!(term.marked_text_range(window, cx), None);
                let selected = term.selected_text_range(false, window, cx).unwrap();
                assert_eq!(selected.range, 0..0);

                term.replace_and_mark_text_in_range(None, text, Some(2..3), window, cx);
                term.replace_text_in_range(None, "仮名", window, cx);
                assert_eq!(term.marked_text_range(window, cx), None);
                let selected = term.selected_text_range(false, window, cx).unwrap();
                assert_eq!(selected.range, 0..0);
            });
            feed.take_input();
            assert_eq!(feed.unsent.make_contiguous(), "仮名".as_bytes());
        });
    }

    #[gpui::test]
    fn every_pair_of_terminal_colors_can_be_read(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        let theme = cx.update(|cx| style(ui::CARD, cx).theme);
        let colors = || (0..16).map(|index| theme.color(index));
        let texts = || colors().chain([theme.foreground]);
        for ground in colors().chain([theme.background]) {
            for text in texts().filter(|text| *text != ground) {
                let shown = readable(text, ground).unwrap_or(text);
                assert!(contrast(shown, ground) >= LEAST, "{text:?} on {ground:?}");
            }
        }
        // Text that can be read keeps its color.
        assert!(readable(theme.foreground, theme.background).is_none());
        assert!(readable(theme.color(1), theme.background).is_none());
    }

    #[test]
    fn only_an_address_on_this_computer_is_offered() {
        for (text, address) in [
            (
                "  ➜  Local:   http://localhost:5173/",
                Some("http://localhost:5173/"),
            ),
            (
                "Listening on http://127.0.0.1:8000.",
                Some("http://127.0.0.1:8000"),
            ),
            (
                "(see https://[::1]:3000/a?b=1)",
                Some("https://[::1]:3000/a?b=1"),
            ),
            ("open http://[::1]", Some("http://[::1]")),
            (
                "Network: http://192.168.1.4:5173/ http://localhost:1",
                Some("http://localhost:1"),
            ),
            ("http://localhost:80@evil.example/", None),
            ("http://localhost.evil.example/", None),
            ("http://localhost:99999/", None),
            ("http://evil.example/http://localhost:80", None),
            ("file://localhost/etc/passwd", None),
        ] {
            assert_eq!(local_address(text).as_deref(), address, "{text}");
        }
    }

    #[test]
    fn a_link_is_the_one_under_the_pointer() {
        let text = "a https://one.example/x, https://two.example (y)";
        assert_eq!(link_around(text, 1), None);
        assert_eq!(link_around(text, 3).unwrap(), "https://one.example/x");
        assert_eq!(link_around(text, 23).unwrap(), "https://one.example/x");
        assert_eq!(link_around(text, 24), None);
        assert_eq!(link_around(text, 30).unwrap(), "https://two.example");
    }
}
