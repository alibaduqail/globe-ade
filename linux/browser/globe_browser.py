"""Globe's Linux companion. Rust embeds this file and launches python3 -I -B -c."""

import base64
import io
import json
import os
import re
import struct
import sys
import tempfile
import time
import unicodedata
import uuid
from collections import deque
from dataclasses import dataclass
from urllib.parse import urlsplit


MAX_LINE = 25 << 20
MAX_DOCUMENT = 4 << 20
MAX_CAPTURE = 4 << 20
MAX_TABS = 10
MAX_WINDOWS = 4
GRANT_SECONDS = 300
VIEWPORTS = {
    "Fill window": (-1, -1),
    "Phone": (390, 844),
    "Phone landscape": (844, 390),
    "Tablet": (768, 1024),
    "Tablet landscape": (1024, 768),
}
DENIED = "Open the page in this thread and choose Allow Agent in Globe Browser."
BAD_ADDRESS = "Enter an HTTP or HTTPS address without a username or password."


def safe_text(value):
    return all(unicodedata.category(c) not in ("Cc", "Cf", "Cs") for c in value)


def address(value, *, typed=False):
    """Only the native address field can infer a scheme."""
    if not isinstance(value, str) or not value or not safe_text(value):
        return None
    if typed:
        value = value.strip()
    if "\\" in value or any(c.isspace() for c in value) or len(value.encode()) > 8192:
        return None
    if typed and "://" not in value:
        local = re.match(r"^(?:localhost|127(?:\.\d{1,3}){3}|\[::1\])(?=[:/?#]|$)", value, re.I)
        value = ("http://" if local else "https://") + value
    try:
        url = urlsplit(value)
        if (url.scheme not in ("http", "https") or not url.hostname or url.port == 0
                or url.username is not None or "%" in url.netloc or url.netloc.endswith(":")
                or len(value.encode()) > 8192):
            return None
        # urllib permits suffixes after a bracketed host on some Python versions.
        if "[" in url.netloc or "]" in url.netloc:
            if not re.fullmatch(r"\[[0-9a-fA-F:.]+\](?::[0-9]+)?", url.netloc):
                return None
        return value
    except ValueError:
        return None


def shareable(value):
    return value.split("#", 1)[0].split("?", 1)[0] if address(value) else ""


def title(text):
    return "".join(c if safe_text(c) else " " for c in text[:100]).strip()


@dataclass(frozen=True)
class Grant:
    tab: str
    document: int
    uri: str
    start: float
    zoom: float

    def permits(self, tab, document, uri, now):
        return (self.tab == tab and self.document == document and self.uri == uri
                and self.start <= now < self.start + GRANT_SECONDS)


def json_bytes(value):
    # JavaScript can return a trailing unmatched UTF-16 surrogate after a bounded slice.
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode(
        "utf-8", "replace")


def frame(header, body=b""):
    data = json_bytes(header)
    if not 1 <= len(data) <= 32768:
        raise ValueError("Browser event header too large")
    return struct.pack(">I", len(data)) + data + body


def reply(request_id, result):
    header = {"kind": "reply", "id": request_id, "length": 0}
    if isinstance(result, dict):
        body = json_bytes(result)
        if len(body) <= ((6 if "png" in result else 1) << 20):
            return frame(dict(header, length=len(body)), body)
        result = "The page is too large."
    return frame(dict(header, error=result))


def selection(thread, visual, text):
    if (not isinstance(text, str) or not text.strip()
            or not safe_text(text.translate({9: None, 10: None, 13: None})) or len(text.encode()) > 16384):
        return None
    try:
        return frame({"kind": "selection", "thread": thread, "visual": visual, "text": text})
    except ValueError:
        return None


def attach(thread, uri, png):
    if not png or len(png) > 16 << 20 or not png.startswith(b"\x89PNG\r\n\x1a\n"):
        return None
    return frame({"kind": "attach", "thread": thread, "text": shareable(uri),
                  "length": len(png)}, png)


def read_request(line):
    if len(line) > MAX_LINE:
        raise ValueError("Browser request too large")
    request = json.loads(line.decode("utf-8"))
    kind = request["kind"]
    if kind == "shortcuts":
        if not isinstance(request["bindings"], list) or len(request["bindings"]) > 32:
            raise ValueError("Invalid browser shortcuts")
        return request
    thread = request["thread"]
    if not 1 <= len(thread.encode()) <= 512 or not safe_text(thread):
        raise ValueError("Invalid thread")
    if kind in ("preview", "html_preview") or "approval" in request:
        query = request["approval"] if "approval" in request else request
        if not 1 <= len(query["id"].encode()) <= 64:
            raise ValueError("Invalid request id")
    if kind == "external" and not 1 <= len(request["urls"]) <= 8:
        raise ValueError("Invalid link count")
    if kind in ("html_render", "html_preview"):
        html = request["document"]
        if not html.strip() or "\0" in html or len(html.encode()) > MAX_DOCUMENT:
            raise ValueError("Invalid visual")
        if "selection" in request:
            request["selection"] = str(uuid.UUID(request["selection"]))
    return request


class Pipe:
    """Never wait on a slow reader while GTK is handling input."""

    def __init__(self, output):
        self.output = output
        self.failed = False
        self.pending = deque()
        self.input = bytearray()
        os.set_blocking(output, False)

    def send(self, packet):
        if len(self.pending) >= 8:
            # Reset the link instead of silently losing tab lifecycle messages.
            self.failed = True
            Gtk.main_quit()
            return
        self.pending.append(memoryview(packet))
        if len(self.pending) == 1:
            GLib.io_add_watch(self.output, GLib.PRIORITY_DEFAULT, GLib.IO_OUT | GLib.IO_ERR,
                              self.write)

    def write(self, *_):
        data = self.pending[0]
        try:
            size = os.write(self.output, data)
        except BlockingIOError:
            return True
        except OSError:
            Gtk.main_quit()
            return False
        if size == len(data):
            self.pending.popleft()
        else:
            self.pending[0] = data[size:]
        return bool(self.pending)

    def read(self, _source, _condition, app):
        try:
            chunk = os.read(0, 65536)
            if chunk:
                # Only scan new bytes. Large HTML requests can span thousands of reads.
                *lines, tail = chunk.split(b"\n")
                for line in lines:
                    self.input.extend(line)
                    app.receive(read_request(self.input))
                    self.input.clear()
                self.input.extend(tail)
                if len(self.input) > MAX_LINE:
                    raise ValueError("Browser request too large")
                return True
        except (ValueError, TypeError, AttributeError, KeyError, RuntimeError, OSError, GLib.Error):
            self.failed = True
            print("Couldn’t process a browser request.", file=sys.stderr)
        Gtk.main_quit()
        return False


def load_gtk():
    global Gtk, Gdk, GLib, WebKit, Pango, cairo, PageFrame
    import gi

    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    gi.require_version("WebKit2", "4.1")
    gi.require_foreign("cairo")
    import cairo
    from gi.repository import Gdk, GLib, Gtk, Pango, WebKit2 as WebKit

    if not hasattr(WebKit.WebView, "call_async_javascript_function"):
        raise ImportError("WebKitGTK 2.40 or newer is required")

    class PageFrame(Gtk.Bin):
        """Allocate the page itself at its requested size even in a wider window."""

        def __init__(self):
            super().__init__()
            self.set_has_window(False)
            self.size = (-1, -1)

        def resize_page(self, size):
            self.size = size
            self.set_size_request(*size)
            self.queue_resize()

        def do_get_request_mode(self):
            return Gtk.SizeRequestMode.CONSTANT_SIZE

        def do_get_preferred_width(self):
            return 1, 1

        def do_get_preferred_height(self):
            return 1, 1

        def do_size_allocate(self, allocation):
            self.set_allocation(allocation)
            child = self.get_child()
            if child and child.get_visible():
                bounds = Gdk.Rectangle()
                x, y, bounds.width, bounds.height = page_bounds(
                    allocation.width, allocation.height, self.size)
                bounds.x, bounds.y = allocation.x + x, allocation.y + y
                child.size_allocate(bounds)


def web_context():
    context = WebKit.WebContext.new_ephemeral()
    if not context.get_sandbox_enabled():
        context.set_sandbox_enabled(True)
    if not context.get_sandbox_enabled():
        raise RuntimeError("WebKit sandbox unavailable")
    context.connect("download-started", lambda _, download: download.cancel())
    return context


def web_view(context, **properties):
    web = WebKit.WebView(web_context=context, **properties)
    settings = web.get_settings()
    settings.set_allow_file_access_from_file_urls(False)
    settings.set_allow_universal_access_from_file_urls(False)
    settings.set_javascript_can_access_clipboard(False)
    settings.set_javascript_can_open_windows_automatically(False)
    settings.set_enable_developer_extras(False)
    settings.set_enable_fullscreen(False)
    settings.set_enable_webrtc(False)
    settings.set_enable_media_stream(False)
    web.drag_dest_unset()
    web.connect("permission-request", lambda _, request: request.deny() or True)
    web.connect("run-file-chooser", lambda _, request: request.cancel() or True)
    web.connect("authenticate", lambda _, request: request.cancel() or True)
    web.connect("script-dialog", lambda *_: True)
    web.connect("context-menu", lambda *_: True)
    web.connect("print", lambda *_: True)
    return web


def isolated(web, body, callback, arguments=None):
    """Run only helper-owned functions in a separate world. A page has no IPC bridge."""
    def done(view, result, _):
        try:
            value = view.call_async_javascript_function_finish(result)
            data = json.loads(value.to_json(0))
        except (GLib.Error, ValueError, TypeError, AttributeError):
            data = None
        callback(data if isinstance(data, dict) else None)

    args = GLib.Variant("a{sv}", {key: GLib.Variant("i", value)
                                 for key, value in (arguments or {}).items()})
    web.call_async_javascript_function(body, -1, args, "globe-native", None, None, done, None)


def capture(web, pixels, callback, *, preview=None):
    def done(view, result, _):
        try:
            surface = view.get_snapshot_finish(result)
            width, height = surface.get_width(), surface.get_height()
            if preview:
                # OffscreenWindow can allocate more height than the document.
                # Crop the extra rows, and render HiDPI snapshots in CSS pixels.
                w, h = preview
                factor = width / w
                if factor < 1 or height < round(h * factor):
                    callback(None)
                    return
                if (width, height) != preview:
                    cropped = cairo.ImageSurface(cairo.FORMAT_ARGB32, w, h)
                    target = cairo.Context(cropped)
                    surface.set_device_scale(factor, factor)
                    target.set_source_surface(surface, 0, 0)
                    target.paint()
                    surface = cropped
            elif max(width, height) > pixels:
                scale = pixels / max(width, height)
                scaled = cairo.ImageSurface(cairo.FORMAT_ARGB32, max(1, round(width * scale)),
                                            max(1, round(height * scale)))
                target = cairo.Context(scaled)
                target.scale(scale, scale)
                target.set_source_surface(surface, 0, 0)
                target.paint()
                surface = scaled
            image = io.BytesIO()
            surface.write_to_png(image)
            png = image.getvalue()
        except (GLib.Error, cairo.Error, AttributeError, OSError):
            png = None
        callback(png)

    web.get_snapshot(WebKit.SnapshotRegion.VISIBLE, WebKit.SnapshotOptions.NONE, None, done, None)


def row():
    return Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=5, margin=6)


def label(text):
    return Gtk.Label(label=text, xalign=0, hexpand=True, ellipsize=Pango.EllipsizeMode.END)


def button(text, clicked, icon=None):
    if icon:
        item = Gtk.Button.new_from_icon_name(icon, Gtk.IconSize.BUTTON)
        item.set_tooltip_text(text)
        item.get_accessible().set_name(text)
    else:
        item = Gtk.Button(label=text)
    item.connect("clicked", lambda _: clicked())
    return item


def find(web, text):
    controller = web.get_find_controller()
    controller.search_finish()
    if text:
        controller.search(text, WebKit.FindOptions.CASE_INSENSITIVE | WebKit.FindOptions.WRAP_AROUND,
                          1000)


SNAPSHOT = """
const nodes = [];
const tree = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT);
const roles = {A:"link", BUTTON:"button", H1:"heading", H2:"heading", H3:"heading",
  H4:"heading", INPUT:"textbox", TEXTAREA:"textbox", SELECT:"combobox", LABEL:"label", P:"paragraph"};
let visited = 0;
while (nodes.length < 250 && visited++ < 4000 && tree.nextNode()) {
  const el = tree.currentNode;
  const role = (el.getAttribute("role") || roles[el.tagName] || "").slice(0, 40);
  if (!role || el.matches("input[type=hidden],input[type=password],input[type=file]") ||
      el.closest("[hidden],[aria-hidden=true],[inert],[contenteditable]") ||
      !el.getClientRects().length || getComputedStyle(el).visibility !== "visible") continue;
  const name = el.getAttribute("aria-label") || el.getAttribute("placeholder") ||
      (el.matches("input,textarea,select") || el.querySelector("input,textarea,select,[contenteditable]")
        ? "" : el.innerText) || "";
  if (name) nodes.push({role, name: name.slice(0, 220).trim()});
}
return {nodes, truncated: nodes.length >= 250 || visited >= 4000, title: document.title.slice(0, 180)};
"""
SCROLL = "window.scrollBy(dx, dy); return {scrolled: true};"


def page_bounds(width, height, size):
    w, h = size if size[0] > 0 else (max(1, width), max(1, height))
    return max(0, (width - w) // 2), max(0, (height - h) // 2), w, h


def viewport(action):
    mode = action.get("mode")
    if mode == "fill":
        return VIEWPORTS["Fill window"]
    if mode == "preset":
        name = {"phone": "Phone", "tablet": "Tablet"}.get(action.get("preset"))
        if name and action.get("orientation", "portrait") in ("portrait", "landscape"):
            if action.get("orientation") == "landscape":
                name += " landscape"
            return VIEWPORTS[name]
    if mode == "freeform":
        sizes = (action.get("width"), action.get("height"))
        if all(type(v) is int and 240 <= v <= 4096 for v in sizes):
            return sizes
    return None


def browser_key(bindings, event):
    codepoint = Gdk.keyval_to_unicode(event.keyval)
    key = (Gdk.keyval_name(event.keyval) or "").lower().replace("_", "")
    key = {"return": "enter"}.get(key, key)
    if codepoint >= 33 and codepoint != 127:
        key = chr(codepoint).lower()
    mask = Gdk.ModifierType
    flags = {"control": mask.CONTROL_MASK, "platform": mask.SUPER_MASK,
             "alt": mask.MOD1_MASK, "shift": mask.SHIFT_MASK}
    for binding in bindings:
        if binding["key"] != key:
            continue
        if all(bool(event.state & flag) == binding.get(name, False)
               for name, flag in flags.items()
               if not (name == "shift" and not key.isalnum() and not binding.get(name))):
            return binding["command"]
    if event.state & mask.CONTROL_MASK:
        return {"t": "newTab", "w": "closeTab"}.get(key)
    if key == "escape":
        return "escape"
    return None


class Tab:
    def __init__(self, browser):
        self.id = str(uuid.uuid4())
        self.document = 0
        self.requested = None
        self.ready = False
        self.browser = browser
        self.page = Gtk.ScrolledWindow()
        self.web = web_view(browser.context)
        self.web.connect("decide-policy", self.policy)
        self.web.connect("load-changed", self.changed)
        self.web.connect("load-failed", self.failed)
        self.web.connect("web-process-terminated", self.failed)
        self.web.connect("notify::uri", self.updated)
        self.web.connect("notify::title", self.updated)
        self.web.connect("notify::is-loading", self.updated)
        self.web.connect("button-press-event", lambda *_: browser.revoke())
        self.frame = PageFrame()
        self.frame.add(self.web)
        self.page.add(self.frame)
        self.tab = Gtk.Box(spacing=4)
        self.name = label("New tab")
        self.name.set_max_width_chars(20)
        self.tab.add(self.name)
        self.tab.add(button("Close tab", lambda: browser.close_tab(self), "window-close-symbolic"))
        self.tab.show_all()
        self.page.show_all()

    def set_viewport(self, size):
        self.frame.resize_page(size)

    def load(self, uri):
        self.requested = uri
        self.ready = False
        self.web.load_uri(uri)
        self.web.grab_focus()
        self.browser.refresh()

    def policy(self, web, decision, kind):
        # No external handlers, new windows, downloads or file URLs.
        allowed = False
        try:
            if kind == WebKit.PolicyDecisionType.NAVIGATION_ACTION:
                uri = decision.get_navigation_action().get_request().get_uri()
                allowed = address(uri) is not None
            elif kind == WebKit.PolicyDecisionType.RESPONSE:
                uri = decision.get_response().get_uri()
                allowed = bool(address(uri) and decision.is_mime_type_supported())
        finally:
            if allowed:
                decision.use()
            else:
                decision.ignore()
                if self.browser.current() is self:
                    self.browser.status.set_text("Blocked a link, pop-up, or download.")
        return True

    def changed(self, web, event):
        if event == WebKit.LoadEvent.STARTED:
            self.document += 1
            self.ready = False
            if self.browser.current() is self:
                self.browser.revoke()
                self.browser.status.set_text("Loading…")
        elif event == WebKit.LoadEvent.COMMITTED:
            self.requested = web.get_uri()
            self.ready = bool(address(self.requested))
        elif event == WebKit.LoadEvent.FINISHED and self.ready and self.browser.current() is self:
            self.browser.status.set_text("Private session")
        self.updated(web)

    def failed(self, web, *_):
        self.ready = False
        if self.browser.current() is self:
            self.browser.revoke()
            self.browser.status.set_text("Couldn’t load this page. Choose Reload to retry.")
            self.browser.refresh()
        return True

    def updated(self, web, *_):
        uri = web.get_uri()
        self.name.set_text(title(web.get_title() or shareable(uri) or "New tab"))
        if self.browser.current() is self:
            grant = self.browser.grant
            if grant and grant.uri != uri:
                self.browser.revoke()
            self.browser.refresh()

    def loaded(self):
        return self.ready and not self.web.is_loading() and bool(address(self.web.get_uri()))


class Browser:
    def __init__(self, app, thread):
        self.app = app
        self.thread = thread
        self.context = web_context()
        self.tabs = {}
        self.grant = self.dialog = self.expiry = None
        self.window = Gtk.Window()
        self.window.set_default_size(1050, 760)
        self.window.connect("destroy", self.closed)
        self.window.connect("unmap", lambda *_: self.revoke())
        self.window.connect("window-state-event", self.window_state)
        self.window.connect("key-press-event", self.key)
        layout = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.window.add(layout)
        navigation = row()
        self.back = button("Back", lambda: self.history(-1), "go-previous-symbolic")
        self.forward = button("Forward", lambda: self.history(1), "go-next-symbolic")
        self.reload = button("Reload or stop", lambda: self.command("refresh"), "view-refresh-symbolic")
        self.entry = Gtk.Entry(placeholder_text="Enter a web address", hexpand=True, width_chars=12)
        self.entry.connect("activate", self.submit)
        self.entry.connect("focus-in-event", lambda *_: self.revoke())
        for item in [self.back, self.forward, self.reload, self.entry,
                     button("Find on page", lambda: self.command("find"), "edit-find-symbolic"),
                     button("New tab", self.add_tab, "tab-new-symbolic")]:
            navigation.add(item)
        layout.add(navigation)
        self.search = Gtk.SearchEntry(placeholder_text="Find on page", no_show_all=True)
        self.search.connect("search-changed", self.search_page)
        self.search.connect("activate", self.search_next)
        self.search.connect("stop-search", lambda *_: self.hide_search())
        layout.add(self.search)
        self.book = Gtk.Notebook(scrollable=True)
        self.book.connect_after("switch-page", self.switched)
        layout.pack_start(self.book, True, True, 0)
        controls = row()
        self.status = label("Private session")
        self.sizes = Gtk.ComboBoxText()
        for name in VIEWPORTS:
            self.sizes.append_text(name)
        self.sizes.set_active(0)
        self.sizes.connect("changed", self.size_changed)
        self.sizes.set_tooltip_text("Viewport size in CSS pixels")
        self.send_image = button("Add screenshot to draft", self.screenshot, "camera-photo-symbolic")
        self.agent = button("Allow Agent…", self.toggle_agent)
        for item in [self.status, self.sizes, self.send_image, self.agent]:
            controls.add(item)
        layout.add(controls)

    def current(self):
        return self.tabs.get(self.book.get_nth_page(self.book.get_current_page()))

    def add_tab(self, uri=None):
        if len(self.tabs) >= MAX_TABS:
            self.status.set_text("Close a tab before opening another.")
            return None
        self.revoke()
        tab = Tab(self)
        self.tabs[tab.page] = tab
        self.book.set_current_page(self.book.append_page(tab.page, tab.tab))
        tab.set_viewport(VIEWPORTS[self.sizes.get_active_text()])
        if uri:
            tab.load(uri)
        else:
            self.entry.grab_focus()
        return tab

    def open(self, uri, approval):
        self.revoke()
        if uri is not None and not address(uri):
            if not self.tabs:
                self.add_tab()
            return BAD_ADDRESS
        previous = self.current()
        if uri is None:
            tab = previous or self.add_tab()
        else:
            tab = None
            if not approval or approval["reuse"]:
                tab = next((candidate for candidate in self.tabs.values()
                            if uri == candidate.web.get_uri() or uri == candidate.requested), None)
            if tab:
                self.book.set_current_page(self.book.page_num(tab.page))
            elif previous and not previous.requested:
                tab = previous
                tab.load(uri)
            else:
                tab = self.add_tab(uri)
        if not tab:
            return "Close a tab before opening another."
        return {"open": True, "granted": False, "tabId": tab.id,
                "message": "Choose Allow Agent to share this page."}

    def close_tab(self, tab):
        self.revoke()
        self.tabs.pop(tab.page)
        self.book.remove_page(self.book.page_num(tab.page))
        tab.page.destroy()
        if not self.tabs:
            self.window.destroy()

    def closed(self, *_):
        self.revoke()
        self.tabs.clear()
        self.app.browsers.pop(self.thread, None)
        self.app.send(frame({"kind": "window", "thread": self.thread, "open": False}))

    def window_state(self, _, event):
        if event.new_window_state & Gdk.WindowState.ICONIFIED:
            self.revoke()
        return False

    def switched(self, *_):
        self.revoke()
        self.hide_search()
        self.status.set_text("Private session")
        self.refresh(force=True)

    def refresh(self, force=False):
        tab = self.current()
        if not tab:
            return
        web = tab.web
        self.back.set_sensitive(web.can_go_back())
        self.forward.set_sensitive(web.can_go_forward())
        self.reload.set_sensitive(bool(tab.requested))
        self.send_image.set_sensitive(tab.loaded())
        self.agent.set_sensitive(tab.loaded())
        if force or not self.entry.has_focus():
            self.entry.set_text(web.get_uri() or tab.requested or "")

    def submit(self, entry):
        uri = address(entry.get_text(), typed=True)
        if not uri:
            self.status.set_text(BAD_ADDRESS)
            entry.select_region(0, -1)
            return
        self.revoke()
        self.current().load(uri)

    def history(self, direction):
        self.revoke()
        web = self.current().web
        if direction < 0:
            web.go_back()
        else:
            web.go_forward()

    def size_changed(self, sizes):
        self.revoke()
        for tab in self.tabs.values():
            tab.web.set_zoom_level(1)
            tab.set_viewport(VIEWPORTS[sizes.get_active_text()])

    def search_page(self, field):
        if tab := self.current():
            find(tab.web, field.get_text())

    def search_next(self, _):
        if tab := self.current():
            tab.web.get_find_controller().search_next()

    def hide_search(self):
        self.search.hide()
        self.search.set_text("")
        if tab := self.current():
            tab.web.get_find_controller().search_finish()

    def key(self, _, event):
        self.revoke()
        command = browser_key(self.app.bindings, event)
        if command:
            self.command(command)
            return True
        return False

    def command(self, name):
        self.revoke()
        if self.dialog or not (tab := self.current()):
            return
        web = tab.web
        if name == "toggle":
            if self.window.get_mapped() and not self.minimized():
                self.window.hide()
            else:
                self.window.present()
        elif name == "refresh":
            if web.is_loading():
                web.stop_loading()
            elif not tab.ready and tab.requested:
                tab.load(tab.requested)
            else:
                web.reload()
        elif name == "newTab":
            self.add_tab()
        elif name == "closeTab":
            self.close_tab(tab)
        elif name == "focusUrl":
            self.entry.grab_focus()
            self.entry.select_region(0, -1)
        elif name == "find":
            self.search.show()
            self.search.grab_focus()
            self.search.select_region(0, -1)
        elif name == "escape":
            self.hide_search()
            web.grab_focus()
            self.refresh(force=True)
        elif name in ("zoomIn", "zoomOut", "resetZoom"):
            delta = 0.1 if name == "zoomIn" else -0.1
            zoom = 1 if name == "resetZoom" else min(3, max(0.5, web.get_zoom_level() + delta))
            web.set_zoom_level(zoom)
            self.status.set_text(f"Zoom {round(zoom * 100)}%")

    def minimized(self):
        window = self.window.get_window()
        return not window or bool(window.get_state() & Gdk.WindowState.ICONIFIED)

    def visible(self, tab, document):
        return (self.app.browsers.get(self.thread) is self and self.window.get_mapped()
                and not self.minimized() and self.current() is tab and tab.document == document
                and tab.loaded())

    def screenshot(self):
        tab = self.current()
        if not tab or not tab.loaded():
            return
        document = tab.document
        uri = tab.web.get_uri()
        self.send_image.set_sensitive(False)

        def captured(png):
            if self.app.browsers.get(self.thread) is self:
                self.refresh()
            if not self.visible(tab, document) or tab.web.get_uri() != uri:
                return
            packet = attach(self.thread, uri, png)
            if packet:
                self.app.send(packet)
            else:
                self.status.set_text("Couldn’t capture this page.")

        capture(tab.web, 2048, captured)

    def revoke(self):
        if self.dialog:
            self.dialog.destroy()
            self.dialog = None
        if grant := self.grant:
            self.grant = None
            if self.expiry:
                GLib.source_remove(self.expiry)
                self.expiry = None
            self.agent.set_label("Allow Agent…")
            self.status.set_text("Agent access ended")
            # switch-page already points at the next tab when this callback runs.
            for tab in self.tabs.values():
                if tab.id == grant.tab:
                    tab.web.set_zoom_level(grant.zoom)
                    tab.set_viewport(VIEWPORTS[self.sizes.get_active_text()])
        return False

    def toggle_agent(self):
        if self.grant:
            self.revoke()
            return
        tab = self.current()
        if not tab or not self.visible(tab, tab.document) or self.dialog:
            return
        document = tab.document
        uri = tab.web.get_uri()
        dialog = Gtk.MessageDialog(transient_for=self.window, modal=True, destroy_with_parent=True,
                                   message_type=Gtk.MessageType.QUESTION,
                                   text="Share this page with the agent?")
        dialog.format_secondary_text(
            f"{urlsplit(uri).netloc}\n\nThe agent in “{self.chat_title}” can read page labels, "
            "take screenshots of signed-in content, scroll, and resize this page for five minutes. "
            "Changing tabs or pages ends access. Choose Take Control to stop sooner.")
        dialog.add_button("Cancel", Gtk.ResponseType.CANCEL)
        dialog.add_button("Allow Agent", Gtk.ResponseType.OK)
        dialog.set_default_response(Gtk.ResponseType.CANCEL)

        def responded(sheet, answer):
            if self.dialog is not sheet:
                return
            self.dialog = None
            sheet.destroy()
            if (answer == Gtk.ResponseType.OK and self.visible(tab, document)
                    and uri == tab.web.get_uri()):
                self.grant = Grant(tab.id, document, uri, time.monotonic(), tab.web.get_zoom_level())
                self.agent.set_label("Take Control")
                self.status.set_text("Agent can see this page")
                self.expiry = GLib.timeout_add(GRANT_SECONDS * 1000, expire)

        def expire():
            self.expiry = None
            return self.revoke()

        self.dialog = dialog
        dialog.connect("response", responded)
        dialog.show_all()

    def permitted(self, tab, grant):
        return (grant is not None and self.grant is grant and tab is not None
                and self.visible(tab, grant.document)
                and grant.permits(tab.id, tab.document, tab.web.get_uri(), time.monotonic()))

    def state(self, tab):
        web = tab.web
        url = shareable(web.get_uri())
        name = title(web.get_title() or "")
        zoom = web.get_zoom_level()
        return {"open": True, "granted": True, "tabId": tab.id, "url": url, "title": name,
                "tabs": [{"tabId": tab.id, "active": True, "shared": True, "url": url, "title": name}],
                "viewport": {"width": round(web.get_allocated_width() / zoom),
                             "height": round(web.get_allocated_height() / zoom)},
                "loading": web.is_loading(), "colorScheme": "system", "recording": False,
                "canGoBack": web.can_go_back(), "canGoForward": web.can_go_forward()}

    def preview(self, request, respond):
        action = request["action"]
        kind = action["kind"]
        state = kind in ("status", "list")
        tab, grant = self.current(), self.grant
        if not self.permitted(tab, grant):
            if grant:
                self.revoke()
            respond({"open": True, "granted": False, "tabs": [],
                     "awaitingUser": bool(self.dialog)} if state else DENIED)
            return
        if request.get("tabId", tab.id) != tab.id:
            respond("The requested tab is not the active shared tab.")
            return

        def finish(result):
            if not self.permitted(tab, grant):
                respond("The page changed or agent access ended.")
            else:
                respond(result or "Couldn’t inspect this page.")

        def captured(png):
            finish({"png": base64.b64encode(png).decode()} if png and len(png) <= MAX_CAPTURE
                   else "Couldn’t capture this page.")

        if state:
            respond(self.state(tab))
        elif kind == "screenshot":
            capture(tab.web, 980, captured)
        elif kind == "snapshot":
            isolated(tab.web, SNAPSHOT, finish)
        elif kind == "resize" and (size := viewport(action)):
            tab.web.set_zoom_level(1)
            tab.set_viewport(size)

            until = time.monotonic() + 3

            def measured(actual):
                if not self.permitted(tab, grant):
                    respond("Agent access ended.")
                    return
                state = self.state(tab)
                target = state["viewport"] if size[0] < 0 else {"width": size[0], "height": size[1]}
                if actual == target and state["viewport"] == target:
                    finish(state)
                elif time.monotonic() < until:
                    GLib.timeout_add(25, resized)
                else:
                    respond("The page did not reach the requested viewport size.")

            def resized():
                if not self.permitted(tab, grant):
                    respond("Agent access ended.")
                else:
                    isolated(tab.web, "return {width:innerWidth,height:innerHeight};", measured)
                return False

            GLib.idle_add(resized)
        elif (kind == "act" and action.get("action") == "scroll"
              and set(action) <= {"kind", "action", "deltaX", "deltaY"}):
            dx, dy = action.get("deltaX", 0), action.get("deltaY", 0)
            if (not dx and not dy) or not all(type(v) is int and -32768 <= v <= 32767
                                                for v in (dx, dy)):
                respond("Provide a scroll distance.")
            else:
                isolated(tab.web, SCROLL, finish, {"dx": dx, "dy": dy})
        else:
            respond("That browser action isn’t available on Linux.")


# WebView's construct-only policy applies to the entire view, including load_html.
# The content filter blocks requests independently of markup and page scripts.
OFFLINE_RULES = [
    {"trigger": {"url-filter": ".*"}, "action": {"type": "block"}},
    {"trigger": {"url-filter": "^data:"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^about:blank$"}, "action": {"type": "ignore-previous-rules"}},
]


def interactive(request):
    return (request["kind"] == "html_render" and request.get("interactive") is True
            and request.get("selection") is None)


def visual_policy(scripts):
    code = "'unsafe-inline'" if scripts else "'none'"
    return (f"default-src 'none'; script-src {code}; style-src 'unsafe-inline'; "
            "img-src data:; font-src data:; connect-src 'none'; object-src 'none'; media-src 'none'; "
            "base-uri 'none'; form-action 'none'; frame-src 'none'; worker-src 'none'; "
            "manifest-src 'none'; child-src 'none'")


BLOCK_PEER_CONNECTIONS = """
for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "WebTransport"]) {
  Object.defineProperty(window, name, {value:undefined, configurable:false, writable:false});
}
"""
MEASURE = """
const box = document.body?.getBoundingClientRect();
const bottom = box ? box.bottom + (parseFloat(getComputedStyle(document.body).marginBottom) || 0) : 0;
const scroll = document.documentElement.scrollHeight;
const missingImages = [];
for (let i=0; i<Math.min(document.images.length,250) && missingImages.length<16; ++i) {
  const image = document.images[i];
  if (!image.naturalWidth) missingImages.push(image.alt.trim().slice(0,120) || "Image "+(i+1));
}
return {text:(document.body?.innerText || "").slice(0,16000), missingImages,
  scripted:document.scripts.length > 0, height:Math.max(1, Math.ceil(bottom), scroll>innerHeight ? scroll : 0)};
"""
SELECTION = "return {text:window.getSelection()?.toString().slice(0,16385)};"


class Visual:
    def __init__(self, app, request):
        self.app = app
        self.thread = request["thread"]
        self.preview = request["kind"] == "html_preview"
        self.query = request.get("id")
        self.selection = request.get("selection")
        self.scripts = interactive(request)
        self.width = request.get("width", 860)
        self.window = Gtk.OffscreenWindow() if self.preview else Gtk.Window()
        if not self.preview:
            self.window.set_default_size(self.width, 650)
        self.window.connect("destroy", self.closed)
        self.status = label("Opening visual…")
        self.timeout = None
        self.initial = True
        sandbox = "sandbox allow-scripts" if self.scripts else "sandbox"
        policy = sandbox + "; " + visual_policy(self.scripts)
        self.web = web_view(web_context(), default_content_security_policy=policy)
        if self.web.get_default_content_security_policy() != policy:
            raise RuntimeError("WebKit did not apply the visual policy")
        settings = self.web.get_settings()
        settings.set_enable_javascript_markup(self.scripts)
        settings.set_enable_dns_prefetching(False)
        settings.set_enable_page_cache(False)
        settings.set_enable_webgl(False)
        settings.set_enable_html5_local_storage(False)
        settings.set_hardware_acceleration_policy(WebKit.HardwareAccelerationPolicy.NEVER)
        if self.scripts:
            guard = WebKit.UserScript.new(BLOCK_PEER_CONNECTIONS,
                                           WebKit.UserContentInjectedFrames.ALL_FRAMES,
                                           WebKit.UserScriptInjectionTime.START, None, None)
            self.web.get_user_content_manager().add_script(guard)
        self.web.connect("decide-policy", self.policy)
        self.web.connect("load-changed", self.loaded)
        self.web.connect("load-failed", self.failed)
        self.web.connect("web-process-terminated", self.failed)
        if self.preview:
            self.web.set_size_request(self.width, 240)
            self.window.add(self.web)
        else:
            self.window.set_title("Globe Visual · " + title(request["title"]))
            layout = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
            self.window.add(layout)
            controls = row()
            controls.add(self.status)
            search = Gtk.SearchEntry(placeholder_text="Find in visual", width_chars=14)
            search.connect("search-changed", lambda field: find(self.web, field.get_text()))
            search.connect("activate", lambda _: self.web.get_find_controller().search_next())
            controls.add(search)
            if self.selection and not self.scripts:
                controls.add(button("Ask in side chat", self.ask))
            controls.add(button("Zoom out", lambda: self.zoom(-0.1), "zoom-out-symbolic"))
            controls.add(button("Zoom in", lambda: self.zoom(0.1), "zoom-in-symbolic"))
            layout.add(controls)
            layout.pack_start(self.web, True, True, 0)

    def zoom(self, change):
        self.web.set_zoom_level(min(3, max(0.5, self.web.get_zoom_level() + change)))

    def begin(self, request):
        self.window.show_all()
        if not self.preview:
            self.window.present()
        self.timeout = GLib.timeout_add(9000, self.expired)
        appearance = request.get("appearance") or "light dark"
        head = ('<!doctype html><meta charset="utf-8"><meta name="referrer" content="no-referrer">'
                f'<meta http-equiv="Content-Security-Policy" content="{visual_policy(self.scripts)}">'
                '<meta http-equiv="x-dns-prefetch-control" content="off">'
                f'<meta name="color-scheme" content="{appearance}">'
                '<style>body{font:14px system-ui,sans-serif}img,svg{max-width:100%}</style>')

        def prepared(store=None, result=None, _=None):
            try:
                if store is not None:
                    self.app.rules = store.save_finish(result)
                if self.timeout is None:
                    return
                self.web.get_user_content_manager().add_filter(self.app.rules)
            except (GLib.Error, TypeError):
                self.finish("Couldn’t isolate this visual.")
                return
            self.web.load_html(head + request["document"], None)

        if self.app.rules:
            prepared()
        else:
            self.app.filters.save("offline-" + uuid.uuid4().hex, GLib.Bytes.new(json_bytes(OFFLINE_RULES)),
                                  None, prepared, None)

    def policy(self, web, decision, kind):
        allowed = False
        try:
            if kind == WebKit.PolicyDecisionType.NAVIGATION_ACTION and self.initial:
                allowed = decision.get_navigation_action().get_request().get_uri() == "about:blank"
                self.initial = False
            elif kind == WebKit.PolicyDecisionType.RESPONSE:
                allowed = decision.get_response().get_uri() == "about:blank"
        finally:
            if allowed:
                decision.use()
            else:
                decision.ignore()
        return True

    def ask(self):
        def selected(value):
            if self.app.visuals.get(self.thread) is not self or not self.window.get_mapped():
                return
            packet = selection(self.thread, self.selection, (value or {}).get("text"))
            if packet:
                self.app.send(packet)
            else:
                self.status.set_text("Select a short passage first.")

        isolated(self.web, SELECTION, selected)

    def loaded(self, web, event):
        if event != WebKit.LoadEvent.FINISHED or self.timeout is None:
            return
        self.initial = False
        if self.preview:
            isolated(web, MEASURE, self.measured)
        else:
            self.finish({})

    def measured(self, layout):
        if self.timeout is None:
            return
        if not layout or not isinstance(layout.get("height"), int):
            self.finish("Couldn’t measure the visual.")
            return
        height = layout["height"]
        visible = max(80, min(4000, height))
        self.web.set_size_request(self.width, visible)
        self.window.resize(self.width, visible)
        notes = []
        if layout.pop("scripted"):
            notes.append({"level": "warning", "text": "Scripts are disabled in previews."})
        if layout["missingImages"]:
            notes.append({"level": "warning", "text": "Embed missing images using data URLs."})
        layout.update(width=self.width, height=min(visible, 2000), contentHeight=height,
                      capturedHeight=visible, truncated=height > visible, consoleMessages=notes)

        def captured(png):
            if self.timeout is None:
                return
            if png and len(png) <= MAX_CAPTURE:
                self.finish(dict(layout, png=base64.b64encode(png).decode()))
            else:
                self.finish("Couldn’t capture the visual.")

        def ready(viewport):
            if self.timeout is None:
                return
            if viewport and viewport.get("width") == self.width and viewport.get("height", 0) >= visible:
                capture(self.web, max(self.width, visible), captured, preview=(self.width, visible))
            else:
                GLib.timeout_add(25, resized)

        def resized():
            if self.timeout is not None:
                # The GTK allocation and the WebKit process resize separately.
                isolated(self.web, "return {width:innerWidth,height:innerHeight};", ready)
            return False

        GLib.idle_add(resized)

    def expired(self):
        self.timeout = None
        self.finish("The visual took too long to load.")
        return False

    def failed(self, *_):
        self.finish("Couldn’t display the visual.")
        return True

    def finish(self, result):
        if self.timeout:
            GLib.source_remove(self.timeout)
            self.timeout = None
        if isinstance(result, str):
            self.status.set_text(result)
            self.web.stop_loading()
        else:
            self.status.set_text("Interactive · Offline" if self.scripts else "Offline visual")
        if self.preview and self.app.preparing is self:
            self.app.send(reply(self.query, result))
            self.window.destroy()

    def closed(self, *_):
        if self.timeout:
            GLib.source_remove(self.timeout)
            self.timeout = None
        if self.app.preparing is self:
            self.app.preparing = None
        if self.app.visuals.get(self.thread) is self:
            self.app.visuals.pop(self.thread)


class Companion:
    def __init__(self, send, filter_directory):
        self.send = send
        self.browsers = {}
        self.visuals = {}
        self.preparing = None
        self.bindings = []
        self.filters = WebKit.UserContentFilterStore.new(filter_directory)
        self.rules = None

    def receive(self, request):
        kind = request["kind"]
        if kind == "shortcuts":
            self.bindings = request["bindings"]
            return
        thread = request["thread"]
        browser = self.browsers.get(thread)
        if kind == "preview":
            def respond(value):
                self.send(reply(request["id"], value))

            if browser:
                browser.preview(request, respond)
            elif request["action"]["kind"] == "list":
                respond({"open": False, "granted": False, "tabs": []})
            elif request["action"]["kind"] == "status":
                respond({"open": False, "granted": False})
            else:
                respond("This thread has no open browser.")
        elif kind == "html_preview":
            if (self.preparing or type(request["width"]) is not int
                    or not 240 <= request["width"] <= 1600
                    or request.get("appearance") not in (None, "dark", "light")):
                self.send(reply(request["id"], "Invalid visual size or another preview is running."))
                return
            self.preparing = Visual(self, request)
            self.preparing.begin(request)
        elif kind == "html_render":
            if thread not in self.visuals and len(self.visuals) >= MAX_WINDOWS:
                self.limit("Close a visual before opening another thread.")
                return
            for other in self.browsers.values():
                other.revoke()
            if previous := self.visuals.get(thread):
                previous.window.destroy()
            visual = Visual(self, request)
            self.visuals[thread] = visual
            visual.begin(request)
        elif kind == "notice" and browser:
            browser.status.set_text(request["message"])
        elif kind == "shortcut" and browser:
            if request["command"] != "toggle":
                browser.window.present()
            browser.command(request["command"])
        elif kind in ("open", "external"):
            approval = request.get("approval")
            if not browser:
                if len(self.browsers) >= MAX_WINDOWS:
                    reason = "Close a browser window before opening another thread."
                    if approval:
                        self.send(reply(approval["id"], reason))
                    else:
                        self.limit(reason)
                    return
                browser = Browser(self, thread)
                self.browsers[thread] = browser
                self.send(frame({"kind": "window", "thread": thread, "open": True}))
            browser.chat_title = title(request["title"])
            browser.window.set_title("Globe Browser · " + browser.chat_title)
            if kind == "external":
                for other in self.browsers.values():
                    other.revoke()
                blocked = False
                for uri in request["urls"]:
                    if not address(uri) or not browser.add_tab(uri):
                        blocked = True
                if not browser.tabs:
                    browser.add_tab()
                if blocked:
                    browser.status.set_text("Check the tab limit and use HTTP or HTTPS links.")
                if request["maximize"]:
                    browser.window.maximize()
            else:
                result = browser.open(request.get("url"), approval)
                if approval:
                    self.send(reply(approval["id"], result))
                if isinstance(result, str):
                    browser.status.set_text(result)
            browser.window.show_all()
            browser.window.present()

    def limit(self, reason):
        dialog = Gtk.MessageDialog(message_type=Gtk.MessageType.INFO, buttons=Gtk.ButtonsType.CLOSE,
                                   text=reason)
        dialog.connect("response", lambda sheet, _: sheet.destroy())
        dialog.show_all()


def main():
    os.umask(0o077)
    # Any diagnostic printed by a desktop library must stay off the framed pipe.
    output = os.dup(1)
    os.dup2(2, 1)
    try:
        load_gtk()
    except (ValueError, ImportError):
        return 78
    if not Gtk.init_check([])[0]:
        return 69
    GLib.set_application_name("Globe Browser")
    pipe = Pipe(output)
    with tempfile.TemporaryDirectory(prefix="globe-visual-") as directory:
        app = Companion(pipe.send, directory)
        GLib.io_add_watch(0, GLib.PRIORITY_DEFAULT, GLib.IO_IN | GLib.IO_HUP | GLib.IO_ERR,
                          pipe.read, app)
        Gtk.main()
        app.send = lambda _: None
        for item in [*app.browsers.values(), *app.visuals.values(), app.preparing]:
            if item:
                item.window.destroy()
    return 1 if pipe.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
