import WebKit

@MainActor
final class Selection: NSView {
    enum Mode { case element, region }
    private let mode: Mode
    private let finish: (CGRect?) -> Void
    private var start: CGPoint?
    private var rect: CGRect = .zero
    private weak var web: WKWebView?
    private var hover: CGPoint?
    private var inspecting = false

    init(mode: Mode, web: WKWebView, finish: @escaping (CGRect?) -> Void) {
        self.mode = mode
        self.web = web
        self.finish = finish
        super.init(frame: .zero)
        if mode == .element {
            let options: NSTrackingArea.Options = [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect]
            addTrackingArea(NSTrackingArea(rect: .zero, options: options, owner: self, userInfo: nil))
        }
    }

    required init?(coder: NSCoder) { nil }
    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func resetCursorRects() { addCursorRect(bounds, cursor: .crosshair) }
    override func cancelOperation(_ sender: Any?) { finish(nil) }

    override func mouseEntered(with event: NSEvent) { mouseMoved(with: event) }

    override func mouseMoved(with event: NSEvent) {
        guard mode == .element else { return }
        hover = convert(event.locationInWindow, from: nil)
        inspect()
    }

    override func mouseExited(with event: NSEvent) {
        guard mode == .element else { return }
        hover = nil
        rect = .zero
        needsDisplay = true
    }

    // Keep only the newest pointer position while WebKit is measuring a target.
    private func inspect() {
        guard !inspecting, let point = hover, let web, window != nil else { return }
        inspecting = true
        web.elementBounds(at: point) { [weak self] outline in
            guard let self else { return }
            self.inspecting = false
            guard let current = self.hover, self.window != nil else { return }
            let target = outline ?? .zero
            if (current == point || target.contains(current)) && target != self.rect {
                self.rect = target
                self.needsDisplay = true
            }
            if current != point { self.inspect() }
        }
    }

    override func mouseDown(with event: NSEvent) {
        start = convert(event.locationInWindow, from: nil)
    }

    override func mouseDragged(with event: NSEvent) {
        guard mode == .region, let start else { return }
        let end = convert(event.locationInWindow, from: nil)
        rect = CGRect(x: min(start.x, end.x), y: min(start.y, end.y),
                      width: abs(end.x - start.x), height: abs(end.y - start.y)).intersection(bounds)
        needsDisplay = true
    }

    override func mouseUp(with event: NSEvent) {
        if mode == .element, let start, bounds.contains(start) {
            finish(CGRect(origin: start, size: .zero))
        } else if mode == .region, rect.width >= 4, rect.height >= 4 {
            finish(rect)
        } else {
            finish(nil)
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        let mask = NSBezierPath(rect: bounds)
        if !rect.isEmpty { mask.appendRect(rect) }
        mask.windingRule = .evenOdd
        NSColor.black.withAlphaComponent(0.12).setFill()
        mask.fill()
        if !rect.isEmpty {
            NSColor.controlAccentColor.setStroke()
            let line = NSBezierPath(rect: rect)
            line.lineWidth = 2
            line.stroke()
        }
    }
}

extension WKWebView {
    // Fixed scripts run in a separate JavaScript world. Arguments cross as
    // structured values and cannot change the script source.
    func isolated(_ script: String, arguments: [String: Any] = [:], then finish: @escaping ([String: Any]?) -> Void) {
        callAsyncJavaScript(script, arguments: arguments, in: nil, in: .defaultClient) { result in
            finish((try? result.get()) as? [String: Any])
        }
    }

    func elementBounds(at point: CGPoint, then finish: @escaping (CGRect?) -> Void) {
        guard bounds.contains(point) else { finish(nil); return }
        let script = """
        const box = document.elementFromPoint(x * innerWidth, y * innerHeight)?.getBoundingClientRect();
        if (!box) return null;
        return {x: box.x / innerWidth, y: box.y / innerHeight, width: box.width / innerWidth, height: box.height / innerHeight};
        """
        let view = bounds
        isolated(script, arguments: ["x": point.x / view.width, "y": point.y / view.height]) { result in
            guard let x = result?["x"] as? Double, let y = result?["y"] as? Double,
                  let width = result?["width"] as? Double, let height = result?["height"] as? Double else {
                finish(nil)
                return
            }
            finish(CGRect(x: x * view.width, y: y * view.height, width: width * view.width,
                          height: height * view.height).intersection(view))
        }
    }

    func element(at point: CGPoint, then finish: @escaping (String?) -> Void) {
        guard !bounds.isEmpty else { finish(nil); return }
        let script = #"""
        let node = document.elementFromPoint(x * innerWidth, y * innerHeight);
        if (!node) return null;
        const parts = [];
        const bounds = node.getBoundingClientRect();
        const box = [bounds.x, bounds.y, bounds.width, bounds.height].map(Math.round);
        const label = node.matches("input,textarea,[contenteditable]") ? "" :
          (node.getAttribute("aria-label") || node.getAttribute("alt") ||
           (node.childElementCount === 0 ? node.firstChild?.nodeValue : "") || "").slice(0, 180);
        for (let depth = 0; node && depth < 5; depth++, node = node.parentElement) {
          if (node.id && node.id.length < 96) { parts.unshift("#" + CSS.escape(node.id)); break; }
          let index = 1;
          for (let previous = node.previousElementSibling; previous && index < 1000; previous = previous.previousElementSibling)
            if (previous.localName === node.localName) index += 1;
          parts.unshift(node.localName.slice(0, 60) + ":nth-of-type(" + index + ")");
        }
        return {selector: parts.join(" > "), label, box: box.join(", ")};
        """#
        isolated(script, arguments: ["x": point.x / bounds.width, "y": point.y / bounds.height]) { result in
            guard let selector = result?["selector"] as? String, let box = result?["box"] as? String,
                  let label = result?["label"] as? String else { finish(nil); return }
            let name = label.split(whereSeparator: \.isWhitespace).joined(separator: " ")
            finish("Element \(selector)" + (name.isEmpty ? "" : " “\(name)”") + " · x, y, width, height: \(box)")
        }
    }

    func capture(_ region: CGRect?, maxPixels: CGFloat, then finish: @escaping (Data?) -> Void) {
        let rect = (region ?? bounds).intersection(bounds)
        guard !rect.isEmpty, !rect.isNull else { finish(nil); return }
        let scale = window?.backingScaleFactor ?? 2
        let factor = min(1, maxPixels / (scale * max(rect.width, rect.height)))
        let configuration = WKSnapshotConfiguration()
        configuration.rect = rect
        configuration.snapshotWidth = NSNumber(value: Double(rect.width * factor))
        takeSnapshot(with: configuration) { image, _ in
            guard let cg = image?.cgImage(forProposedRect: nil, context: nil, hints: nil),
                  cg.width <= 4096, cg.height <= 4096 else { finish(nil); return }
            DispatchQueue.global(qos: .userInitiated).async {
                let image = NSBitmapImageRep(cgImage: cg)
                let png = image.representation(using: .png, properties: [:])
                DispatchQueue.main.async { finish(png) }
            }
        }
    }
}

extension BrowserWindow {
    @objc func pickElement() { choose(.element) }
    @objc func annotate() { choose(.region) }
    @objc func screenshot() {
        guard let tab = selected, Site(tab.web.url) != nil else { message("Open a page first."); return }
        revoke()
        stage.selection = nil
        capture(tab, region: nil)
    }

    private func choose(_ mode: Selection.Mode) {
        guard let tab = selected, Site(tab.web.url) != nil else { message("Open a page first."); return }
        revoke()
        let document = tab.document
        let overlay = Selection(mode: mode, web: tab.web) { [weak self, weak tab] rect in
            guard let self, let tab, self.selected === tab, tab.document == document else { return }
            self.stage.selection = nil
            self.window?.makeFirstResponder(tab.web)
            self.updateToolbar()
            guard let rect else { return }
            if mode == .region {
                self.capture(tab, region: rect)
            } else {
                tab.web.element(at: rect.origin) { [weak self, weak tab] text in
                    guard let self, let tab, tab === self.selected, tab.document == document else { return }
                    guard let text else { self.message("Couldn’t identify that element.", error: true); return }
                    self.review(tab, text: text, png: Data())
                }
            }
        }
        stage.selection = overlay
        window?.makeFirstResponder(overlay)
        message(mode == .element ? "Click an element to review it. Escape cancels." :
                                   "Drag a region to annotate it. Escape cancels.")
    }

    private func capture(_ tab: Tab, region: CGRect?) {
        guard !takingSnapshot else { return }
        takingSnapshot = true
        message("Capturing the visible page…")
        let document = tab.document
        tab.web.capture(region, maxPixels: 2200) { [weak self, weak tab] png in
            guard let self else { return }
            self.takingSnapshot = false
            guard let tab, tab === self.selected, tab.document == document else { return }
            guard let png, png.count <= 16 << 20 else {
                self.message("The page couldn’t be captured. Try a smaller region.", error: true)
                return
            }
            var text = "Screenshot"
            if let r = region {
                let zoom = tab.web.pageZoom
                text = "Region at (\(Int(r.minX / zoom)), \(Int(r.minY / zoom))) · \(Int(r.width / zoom)) × \(Int(r.height / zoom))"
            }
            self.review(tab, text: text, png: png)
        }
    }

    private func review(_ tab: Tab, text: String, png: Data) {
        guard let window, window.attachedSheet == nil else { return }
        let alert = NSAlert()
        alert.messageText = "Add to \(chatTitle.isEmpty ? "your draft" : chatTitle)?"
        alert.informativeText = "Review the page content and add a note. Your draft stays unsent."
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 410, height: 100))
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        let editor = NSTextView(frame: scroll.contentView.bounds)
        editor.isRichText = false
        editor.isVerticallyResizable = true
        editor.autoresizingMask = [.width]
        editor.font = .systemFont(ofSize: 13)
        editor.textContainerInset = NSSize(width: 4, height: 4)
        editor.string = text + (Address.shareable(tab.web.url).map { "\n\($0)" } ?? "") + "\n"
        editor.setSelectedRange(NSRange(location: editor.string.utf16.count, length: 0))
        scroll.documentView = editor
        let content = NSView(frame: NSRect(x: 0, y: 0, width: 410, height: png.isEmpty ? 100 : 302))
        content.addSubview(scroll)
        if !png.isEmpty {
            let preview = NSImageView(frame: NSRect(x: 0, y: 110, width: 410, height: 192))
            preview.imageScaling = .scaleProportionallyDown
            preview.image = NSImage(data: png)
            content.addSubview(preview)
        }
        alert.accessoryView = content
        alert.window.initialFirstResponder = editor
        alert.addButton(withTitle: "Add to Draft")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { [weak self] result in
            guard let self else { return }
            self.updateToolbar()
            guard result == .alertFirstButtonReturn else { return }
            let note = editor.string.trimmingCharacters(in: .whitespacesAndNewlines)
            guard note.utf8.count <= 16384 && (!note.isEmpty || !png.isEmpty) else {
                self.message("Use a shorter note or include a screenshot.", error: true)
                return
            }
            self.emit?(Attachment(thread: self.thread, text: note, png: png))
        }
    }
}
