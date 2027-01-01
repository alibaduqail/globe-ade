"""Exercise the embedded command, then drive the real GTK controls on a disposable X display."""

import base64
import json
import os
import select
import struct
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import globe_browser as browser
from test_browser import unpack


BACKGROUND = (22, 73, 109)
STYLE = """<style>
body { margin:0; padding:32px; background:#16496d; color:white; font:18px system-ui; }
h1 { margin:0 0 12px; } p { max-width:30em; } button { font:inherit; padding:8px; }
</style>"""
STATIC = STYLE + """<title>Static visual</title><h1>Release notes</h1>
<p>Review the upcoming changes.</p>
<script>document.title="Wrong"; document.body.innerText="script ran"</script>"""


def wait(check, reason, timeout=10):
    end = time.monotonic() + timeout
    context = browser.GLib.MainContext.default()
    while time.monotonic() < end:
        for _ in range(10):
            if not context.iteration(False):
                break
        if value := check():
            return value
        time.sleep(0.01)
    raise AssertionError("Timed out waiting for " + reason)


def has_background(pixbuf):
    if pixbuf is None:
        return False
    raw = pixbuf.get_pixels()
    stride = pixbuf.get_rowstride()
    channels = pixbuf.get_n_channels()
    matches = 0
    for y in range(0, pixbuf.get_height(), 20):
        for x in range(0, pixbuf.get_width(), 20):
            offset = y * stride + x * channels
            if all(abs(raw[offset+i] - target) <= 8 for i, target in enumerate(BACKGROUND)):
                matches += 1
                if matches >= 12:
                    return True
    return False


def save_png(path, data):
    from gi.repository import GdkPixbuf
    decoder = GdkPixbuf.PixbufLoader.new_with_type("png")
    decoder.write(data)
    decoder.close()
    pixels = decoder.get_pixbuf()
    assert has_background(pixels), f"{path.name} did not contain the fixture background"
    path.write_bytes(data)
    print(path.name, pixels.get_width(), pixels.get_height(), flush=True)


def save_window(path, window):
    def drawn():
        width, height = window.get_allocated_width(), window.get_allocated_height()
        pixbuf = browser.Gdk.pixbuf_get_from_window(window.get_window(), 0, 0, width, height)
        return pixbuf if has_background(pixbuf) else None

    pixels = wait(drawn, path.name + " window paint")
    pixels.savev(str(path), "png", [], [])
    print(path.name, pixels.get_width(), pixels.get_height(), flush=True)


def wire_smoke(output):
    source = Path(browser.__file__).read_text(encoding="utf-8")
    command = ["/usr/bin/python3", "-I", "-B", "-c", source]
    proc = subprocess.Popen(command, cwd="/", stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def read(size):
        part = bytearray()
        deadline = time.monotonic() + 15
        while len(part) < size:
            remaining = deadline - time.monotonic()
            assert remaining > 0 and select.select([proc.stdout], [], [], remaining)[0], "No helper reply"
            data = os.read(proc.stdout.fileno(), size - len(part))
            assert data, f"Browser exited during smoke test ({proc.poll()})"
            part.extend(data)
        return part

    def exchange(**request):
        proc.stdin.write(json.dumps(request).encode() + b"\n")
        proc.stdin.flush()
        length, = struct.unpack(">I", read(4))
        assert 1 <= length <= 32768
        header = json.loads(read(length))
        assert header.get("length", 0) <= 6 << 20
        assert not header.get("error"), header
        body = read(header.get("length", 0))
        return header, json.loads(body) if body else None

    try:
        proc.stdin.write(b'{"kind":"shortcuts","bindings":[]}\n')
        event, _ = exchange(kind="open", thread="wire", title="Wire test", url=None)
        assert event == {"kind": "window", "thread": "wire", "open": True}
        header, state = exchange(kind="preview", id="status", thread="wire", action={"kind": "status"})
        assert header["id"] == "status" and state["open"] and not state["granted"] and not state["tabs"]
        header, visual = exchange(kind="html_preview", id="offline", thread="wire",
                                  document=STATIC + "<!--" + "x" * 131072 + "-->",
                                  width=640, appearance="dark")
        assert header["id"] == "offline" and visual["width"] == 640
        assert "Release notes" in visual["text"] and "script ran" not in visual["text"]
        png = base64.b64decode(visual["png"], validate=True)
        size = struct.unpack(">II", png[16:24])
        assert size == (640, visual["capturedHeight"]), (size, visual["capturedHeight"])
        save_png(output / "wire-preview.png", png)
        # A new preview must grow past the initial 240px measurement, too.
        _, tall = exchange(kind="html_preview", id="tall", thread="wire",
                           document=STYLE + '<div style="height:1100px">Long preview</div>',
                           width=420, appearance="light")
        png = base64.b64decode(tall["png"], validate=True)
        size = struct.unpack(">II", png[16:24])
        assert tall["capturedHeight"] >= 1100 and size == (420, tall["capturedHeight"]), size
        save_png(output / "wire-preview-tall.png", png)
        proc.stdin.close()
        assert proc.wait(timeout=10) == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        proc.stdout.close()


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.requests.append(self.path)
        page = self.path.split("?")[0]
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        if page == "/first":
            self.send_header("Set-Cookie", "fixture=thread-one; Path=/")
            title = "First page"
        elif page == "/isolation":
            title = "Shared cookie" if "fixture=" in self.headers.get("Cookie", "") else "Private"
        else:
            title = "Next page"
        self.end_headers()
        html = STYLE + f"""<title>{title}</title><h1>{title}</h1>
        <p>Preview a change, then send a screenshot to the draft.</p>
        <button>Review</button><input type="password" value="private-input">
        <div style="height:1800px"></div>
        <script>onscroll = () => {{ if (scrollY > 0) document.title = 'Scrolled' }}</script>"""
        self.wfile.write(html.encode())

    def log_message(self, *_):
        pass


def gtk_smoke(server, output, home):
    packets = []
    app = browser.Companion(packets.append, str(home / "filters"))
    base = f"http://127.0.0.1:{server.server_port}"

    def request(kind, thread="first", **fields):
        line = json.dumps(dict(kind=kind, thread=thread, **fields)).encode()
        app.receive(browser.read_request(line))

    def event(kind):
        wait(lambda: bool(packets), kind + " event")
        header, body = unpack(packets.pop(0))
        assert header["kind"] == kind, header
        return header, body

    def preview(kind, thread="first", tab=None, denied=False, **fields):
        key = str(uuid.uuid4())
        target = {"tabId": tab} if tab else {}
        request("preview", thread=thread, id=key, action=dict(kind=kind, **fields), **target)
        header, body = event("reply")
        assert header["id"] == key and bool(header.get("error")) == denied, header
        if denied:
            assert not body
            return None
        return json.loads(body)

    request("open", title="Release notes", url=base + "/first?secret=never#token",
            approval={"id": "open", "reuse": True})
    assert event("window")[0]["open"]
    header, body = event("reply")
    opened = json.loads(body)
    assert header["id"] == "open" and not opened["granted"]
    win = app.browsers["first"]
    tab = win.current()
    wait(lambda: tab.loaded() and tab.web.get_title() == "First page", "HTTP fixture")
    assert not preview("status")["granted"] and preview("list")["tabs"] == []
    preview("screenshot", denied=True)
    save_window(output / "browser.png", win.window)
    win.window.resize(560, 460)
    wait(lambda: win.window.get_allocated_width() <= 580, "narrow browser")
    save_window(output / "browser-narrow.png", win.window)
    win.send_image.clicked()
    header, data = event("attach")
    assert header["thread"] == "first" and header["text"] == base + "/first"
    save_png(output / "attachment.png", data)
    request("notice", message="Sent to your draft.")
    assert win.status.get_text() == "Sent to your draft."
    win.agent.clicked()
    assert win.dialog and not preview("status")["granted"]
    win.dialog.response(browser.Gtk.ResponseType.OK)
    state = preview("status")
    assert state["granted"] and state["tabId"] == opened["tabId"]
    assert state["url"] == base + "/first" and len(state["tabs"]) == 1
    preview("screenshot", tab=str(uuid.uuid4()), denied=True)
    preview("snapshot", thread="second", tab=opened["tabId"], denied=True)
    preview("evaluate", expression="1", tab=opened["tabId"], denied=True)
    snapshot = preview("snapshot")
    assert any(item["name"] == "First page" for item in snapshot["nodes"])
    assert "private-input" not in json.dumps(snapshot)
    save_png(output / "shared-page.png", base64.b64decode(preview("screenshot")["png"], validate=True))
    sized = preview("resize", mode="preset", preset="phone")
    assert sized["viewport"] == {"width": 390, "height": 844}, sized
    preview("act", action="scroll", deltaY=320)
    wait(lambda: tab.web.get_title() == "Scrolled", "agent scroll")
    win.agent.clicked()
    assert not preview("status")["granted"]
    preview("snapshot", denied=True)

    win.entry.set_text("file:///a.html")
    win.entry.emit("activate")
    assert tab.web.get_uri().startswith(base + "/first")
    win.entry.set_text(base + "/next")
    win.entry.emit("activate")
    wait(lambda: tab.loaded() and tab.web.get_title() == "Next page", "address input")
    win.back.clicked()
    wait(lambda: tab.loaded() and tab.web.get_uri().startswith(base + "/first"), "history")
    win.agent.clicked()
    win.dialog.response(browser.Gtk.ResponseType.OK)
    assert preview("status")["granted"]
    request("open", title="Release notes", url=base + "/next")
    wait(lambda: win.current() is not tab and win.current().loaded(), "second tab")
    assert not preview("status")["granted"] and len(win.tabs) == 2
    preview("screenshot", tab=opened["tabId"], denied=True)
    second = win.current()
    request("shortcut", command="zoomIn")
    zoom = second.web.get_zoom_level()
    assert zoom > 1
    win.agent.clicked()
    win.dialog.response(browser.Gtk.ResponseType.OK)
    assert preview("resize", mode="freeform", width=320, height=480)["viewport"]["width"] == 320
    win.book.set_current_page(0)
    assert win.current() is tab and not preview("status")["granted"]
    win.book.set_current_page(1)
    wait(lambda: second.web.get_allocated_width() > 320 and second.web.get_zoom_level() == zoom,
         "restore the original viewport and zoom after switching tabs")
    request("shortcut", command="find")
    assert win.search.get_visible()
    win.search.set_text("page")
    win.search.emit("stop-search")
    assert not win.search.get_visible()
    request("open", thread="second", title="Another thread", url=base + "/isolation")
    assert event("window")[0]["thread"] == "second"
    other = app.browsers["second"]
    wait(lambda: other.current().loaded() and other.current().web.get_title(), "second window")
    assert other.current().web.get_title() == "Private"
    assert preview("list", thread="second")["tabs"] == []
    other.window.destroy()
    assert event("window")[0] == {"kind": "window", "thread": "second", "open": False}
    request("shortcut", command="toggle")
    wait(lambda: not win.window.get_mapped(), "hide shortcut")
    request("shortcut", command="toggle")
    wait(lambda: win.window.get_mapped(), "show shortcut")
    win.window.destroy()
    assert not event("window")[0]["open"]
    assert not preview("status")["open"]
    print("Browser grants, native controls, and thread isolation passed", flush=True)

    visual_id = str(uuid.uuid4())
    request("html_render", title="Release notes", document=STATIC, selection=visual_id)
    static = app.visuals["first"]
    # WebKit can deliver notify::title after its load-finished event. Keep the
    # exact title assertion: executing the disabled script changes it to Wrong.
    wait(lambda: static.status.get_text() == "Offline visual" and static.web.get_title(),
         "static visual and title")
    assert static.web.get_title() == "Static visual"
    static.web.grab_focus()
    static.web.execute_editing_command("SelectAll")
    static.ask()
    header, _ = event("selection")
    assert header["visual"] == visual_id and header["thread"] == "first"
    assert "Release notes" in header["text"]

    # Only the synthetic server and a disposable file can receive these probes.
    data = home / "not-for-the-visual.js"
    data.write_text('document.body.setAttribute("data-leak","file")', encoding="utf-8")
    offline = STYLE + f"""<title>Offline check</title><h1>Weekly changes</h1>
    <p id="summary">No items selected</p><button>Review</button>
    <img src="{base}/blocked-image" alt="">
    <iframe hidden src="{base}/blocked-frame"></iframe>
    <script src="{data.as_uri()}"></script><script src="{base}/blocked-script"></script>
    <script>
      const count = document.getElementById("summary");
      const review = document.querySelector("button");
      review.addEventListener("click", () => count.textContent = "1 item selected");
      review.click();
      const attempts = [
        fetch("{base}/blocked-fetch"), import("{base}/blocked-import"),
        import("{data.as_uri()}"), fetch("{data.as_uri()}")
      ];
      window.open("{base}/blocked-window");
      Promise.allSettled(attempts).then(results => {{
        const leaked = results.some(r => r.status === "fulfilled") ||
          document.body.dataset.leak || window.opener || window.RTCPeerConnection ||
          window.webkitRTCPeerConnection || window.WebTransport ||
          (window.webkit && window.webkit.messageHandlers &&
           Object.keys(window.webkit.messageHandlers).length);
        document.title = leaked ? "Leak" : count.textContent;
        setTimeout(() => location.href = "{base}/blocked-navigation", 10);
      }});
    </script>"""
    request("html_render", title="Release notes", document=offline, interactive=True)
    visual = app.visuals["first"]
    wait(lambda: visual.web.get_title() == "1 item selected", "inline script with blocked imports")
    save_window(output / "interactive.png", visual.window)
    end = time.monotonic() + 0.5
    wait(lambda: time.monotonic() > end, "navigation policy")
    assert visual.web.get_uri() == "about:blank"
    assert visual.web.get_title() == "1 item selected"
    assert not any(path.startswith("/blocked") for path in server.requests), server.requests
    assert not packets, "A visual emitted an unsolicited command"
    visual.window.destroy()
    print("Static selection and offline inline scripts passed", flush=True)


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Run under Xvfb with an output directory for screenshots.")
    os.umask(0o077)
    output = Path(sys.argv[1]).resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="globe-browser-test-") as directory:
        home = Path(directory)
        for name in ["HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"]:
            target = home / name
            target.mkdir(mode=0o700)
            os.environ[name] = str(target)
        os.environ.update(GDK_BACKEND="x11", LIBGL_ALWAYS_SOFTWARE="1",
                          WEBKIT_DISABLE_DMABUF_RENDERER="1")
        browser.load_gtk()
        assert browser.Gtk.init_check([])[0], "Xvfb is required"
        wire_smoke(output)
        with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
            server.requests = []
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                gtk_smoke(server, output, home)
            finally:
                server.shutdown()
                thread.join(timeout=5)


if __name__ == "__main__":
    main()
