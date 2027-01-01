"""Portable checks for the browser boundary. The GTK checks live in smoke.py."""

import io
import json
import struct
import subprocess
import sys
import unittest
import uuid
from pathlib import Path

import globe_browser as browser


def unpack(packet):
    data = io.BytesIO(packet)
    size, = struct.unpack(">I", data.read(4))
    if not 1 <= size <= 32768:
        raise ValueError("Invalid header size")
    header = json.loads(data.read(size))
    body = data.read()
    if header.get("length", 0) != len(body):
        raise ValueError("Invalid body size")
    return header, body


class BrowserBoundary(unittest.TestCase):
    def test_embedded_helper_reports_missing_desktop_packages_without_writing_a_frame(self):
        # -S removes site-packages so this is repeatable on desktops with GI installed.
        source = Path(browser.__file__).read_text(encoding="utf-8")
        result = subprocess.run([sys.executable, "-I", "-B", "-S", "-c", source],
                                cwd="/", input=b"", capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 78)
        self.assertEqual(result.stdout, b"")

    def test_navigation_never_opens_a_file_or_an_external_handler(self):
        for uri in ["http://localhost:4000/", "https://example.test/", "http://[::1]:8081/"]:
            self.assertEqual(browser.address(uri), uri)
        for uri in ["file:///etc/passwd", "javascript:alert(1)", "data:text/html,hi",
                    "mailto:user@example.test", "globe://new", "https://@host", "https://a:b@host",
                    "http://host:0", "http://host:65536", "https://host\\@server", "http://a b/",
                    "https://[::1]x/", "https://host/%s" % ("x" * 8192), "https://a\n.test",
                    "https://a\u202e.test", "http:////host", "https://%40local/"]:
            with self.subTest(uri=uri[:64]):
                self.assertIsNone(browser.address(uri))
                self.assertIsNone(browser.address(uri, typed=True))
        self.assertIsNone(browser.address("example.test"))
        self.assertEqual(browser.address("example.test", typed=True), "https://example.test")
        self.assertEqual(browser.address("localhost:3000", typed=True), "http://localhost:3000")
        self.assertEqual(browser.address("[::1]:8000", typed=True), "http://[::1]:8000")

    def test_capture_uses_binary_body_and_strips_pairing_secrets(self):
        png = b"\x89PNG\r\n\x1a\nexample"
        header, body = unpack(browser.attach("thread-1", "https://host.test/page?secret#token", png))
        self.assertEqual(header, {"kind": "attach", "thread": "thread-1",
                                  "text": "https://host.test/page", "length": len(png)})
        self.assertEqual(body, png)
        self.assertIsNone(browser.attach("thread-1", "https://host.test", b"bad image"))

    def test_oversize_reply_is_a_framed_error_and_utf8_lengths_are_bytes(self):
        header, body = unpack(browser.reply("q", {"title": "café"}))
        self.assertEqual(header, {"kind": "reply", "id": "q", "length": len(body)})
        self.assertEqual(json.loads(body), {"title": "café"})
        for key, size in [("text", 1 << 20), ("png", 6 << 20)]:
            error, body = unpack(browser.reply("q", {key: "x" * size}))
            self.assertTrue(error["error"])
            self.assertEqual(error["length"], 0)
            self.assertEqual(body, b"")

    def test_only_native_interactive_render_can_request_scripts(self):
        html = {"thread": "t", "document": "<b>visual</b>", "id": "q"}
        for kind, flag, expected in [("html_preview", True, False), ("html_render", False, False),
                                     ("html_render", "true", False), ("html_render", True, True)]:
            request = browser.read_request(json.dumps(dict(html, kind=kind, interactive=flag)).encode())
            self.assertIs(browser.interactive(request), expected)
        both = dict(html, kind="html_render", interactive=True, selection=str(uuid.uuid4()))
        self.assertFalse(browser.interactive(both))
        for bad in [dict(thread=""), dict(thread="x" * 513), dict(document="\0"),
                    dict(document="x" * ((4 << 20) + 1)), dict(selection="unknown")]:
            with self.assertRaises(ValueError):
                browser.read_request(json.dumps(dict(html, kind="html_render", **bad)).encode())

    def test_side_chat_uses_the_exact_visual_token_and_bounds_selection(self):
        token = str(uuid.uuid4())
        header, body = unpack(browser.selection("t", token, "Two\nlines"))
        self.assertEqual(header, {"kind": "selection", "thread": "t", "visual": token,
                                  "text": "Two\nlines"})
        self.assertEqual(body, b"")
        for text in ["   ", "hidden\0", "line\x1b", "é" * 8193]:
            self.assertIsNone(browser.selection("t", token, text))

    def test_consent_is_scoped_to_one_document_and_expires(self):
        uri = "https://example.test/private"
        grant = browser.Grant("tab-a", 3, uri, 100, 1)
        self.assertTrue(grant.permits("tab-a", 3, uri, 100))
        self.assertTrue(grant.permits("tab-a", 3, uri, 399.9))
        for args in [("tab-b", 3, uri, 105), ("tab-a", 4, uri, 105),
                     ("tab-a", 3, uri + "?new", 105), ("tab-a", 3, uri, 400),
                     ("tab-a", 3, uri, 80)]:
            self.assertFalse(grant.permits(*args))

    def test_resize_bounds_match_desktop(self):
        self.assertEqual(browser.page_bounds(558, 410, (390, 844)), (84, 0, 390, 844))
        self.assertEqual(browser.page_bounds(300, 500, (320, 480)), (0, 10, 320, 480))
        self.assertEqual(browser.page_bounds(558, 410, (-1, -1)), (0, 0, 558, 410))
        self.assertEqual(browser.viewport({"mode": "preset", "preset": "phone"}), (390, 844))
        self.assertEqual(browser.viewport({"mode": "preset", "preset": "tablet",
                                           "orientation": "landscape"}), (1024, 768))
        self.assertEqual(browser.viewport({"mode": "freeform", "width": 240, "height": 4096}),
                         (240, 4096))
        for size in [{"mode": "preset", "preset": "unknown"},
                     {"mode": "freeform", "width": 120, "height": 4096},
                     {"mode": "freeform", "width": 300, "height": 5000}]:
            self.assertIsNone(browser.viewport(size))
