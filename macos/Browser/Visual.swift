import WebKit

// A single response with an opaque sandbox origin. Neither the request URL nor
// the HTML can name a path on disk, a browser tab, an app command or a thread.
@MainActor
final class VisualSource: NSObject, WKURLSchemeHandler {
    let url = URL(string: "globe-visual://reply/" + UUID().uuidString)!
    private var bytes: Data?
    let interactive: Bool
    private let policy: String

    private static let rules = #"""
    [
      {"trigger":{"url-filter":".*"},"action":{"type":"block"}},
      {"trigger":{"url-filter":"^data:"},"action":{"type":"ignore-previous-rules"}},
      {"trigger":{"url-filter":"^globe-visual://reply/"},"action":{"type":"ignore-previous-rules"}}
    ]
    """#

    func view(frame: NSRect = .zero) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.defaultWebpagePreferences.allowsContentJavaScript = interactive
        if interactive {
            // No native message handler. Deny direct peer connections as
            // well as the ordinary network loads blocked by CSP and WebKit.
            let guardScript = """
            for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "WebTransport"]) {
              Object.defineProperty(window, name, {value: undefined, configurable: false, writable: false});
            }
            """
            config.userContentController.addUserScript(WKUserScript(
                source: guardScript, injectionTime: .atDocumentStart, forMainFrameOnly: false, in: .page))
        }
        config.setURLSchemeHandler(self, forURLScheme: "globe-visual")
        let view = VisualView(frame: frame, configuration: config)
        view.allowsLinkPreview = false
        return view
    }

    func load(in web: WKWebView, ready: @escaping () -> Bool, failed: @escaping () -> Void) {
        WKContentRuleListStore.default().compileContentRuleList(forIdentifier: "GlobeVisualOffline",
                                                               encodedContentRuleList: Self.rules) { [weak self, weak web] rules, _ in
            guard let self, let web, ready() else { return }
            guard let rules else { failed(); return }
            web.configuration.userContentController.add(rules)
            web.load(URLRequest(url: self.url))
        }
    }

    init(document: String, interactive: Bool = false) {
        self.interactive = interactive
        let script = interactive ? "'unsafe-inline'" : "'none'"
        policy = """
        default-src 'none'; script-src \(script); style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; object-src 'none'; media-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'; worker-src 'none'
        """
        let head = """
        <!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="\(policy)">
        <meta name="referrer" content="no-referrer"><meta name="color-scheme" content="light dark">
        <style>body{font:14px -apple-system,system-ui,sans-serif}img,svg{max-width:100%}</style>
        """
        bytes = Data((head + document).utf8)
    }

    func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        let headers = [
            "Content-Type": "text/html; charset=utf-8",
            "Content-Security-Policy": (interactive ? "sandbox allow-scripts; " : "sandbox; ") + policy,
            "Permissions-Policy": "camera=(), microphone=(), geolocation=(), display-capture=(), clipboard-read=(), clipboard-write=()",
            "Cache-Control": "no-store",
            "X-DNS-Prefetch-Control": "off",
            "Referrer-Policy": "no-referrer",
            "X-Content-Type-Options": "nosniff"
        ]
        guard task.request.url == url, let bytes,
              let result = HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: headers)
        else { task.didFailWithError(URLError(.noPermissionsToReadFile)); return }
        self.bytes = nil
        task.didReceive(result)
        task.didReceive(bytes)
        task.didFinish()
    }

    func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {}
}

@MainActor
private final class VisualView: WKWebView {
    var askInSideChat: (() -> Void)?

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation { [] }
    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation { [] }
    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool { false }

    override func willOpenMenu(_ menu: NSMenu, with event: NSEvent) {
        for entry in menu.items where entry.action != #selector(NSText.copy(_:)) { menu.removeItem(entry) }
        guard askInSideChat != nil, menu.items.contains(where: { $0.isEnabled }),
              event.type == .rightMouseDown || event.type == .rightMouseUp ||
              (event.type == .leftMouseDown && event.modifierFlags.contains(.control)) else { return }
        menu.addItem(withTitle: "Ask in side chat", action: #selector(ask), keyEquivalent: "").target = self
    }

    @objc private func ask() {
        guard window?.isKeyWindow == true else { return }
        askInSideChat?()
    }
}

@MainActor
final class VisualWindow: NSWindowController, WKNavigationDelegate, WKUIDelegate, NSWindowDelegate {
    let web: WKWebView
    private let source: VisualSource
    private let preview: Bool
    private let previewWidth: Int
    private let find = NSSearchField()
    private let status = NSTextField(labelWithString: "Opening visual…")
    private var timeout: Timer?
    private var callback: ((Reply) -> Void)?
    private var started = false
    var closed: (() -> Void)?

    init(document: String, title: String, preview: Bool, width: Int = 728,
         appearance: Appearance = .system, interactive: Bool = false) {
        self.preview = preview
        self.previewWidth = width
        // Only the explicit Run offline action on a saved reply may request this.
        source = VisualSource(document: document, interactive: !preview && interactive)
        let rect = NSRect(x: 0, y: 0, width: preview ? width : 860, height: preview ? 240 : 650)
        web = source.view(frame: rect)
        let window = NSWindow(contentRect: rect, styleMask: preview ? [.borderless] : [.titled, .closable, .resizable, .miniaturizable],
                              backing: .buffered, defer: false)
        super.init(window: window)
        window.appearance = appearance.style
        web.appearance = appearance.style
        window.title = title.isEmpty ? "Globe Visual" : "Visual — \(title)"
        window.isReleasedWhenClosed = false
        window.tabbingMode = .disallowed
        window.delegate = self
        web.navigationDelegate = self
        web.uiDelegate = self
        if preview {
            window.contentView = web
            window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        } else {
            build(window)
        }
    }

    required init?(coder: NSCoder) { nil }

    func onSelection(_ send: @escaping (String) -> Void) {
        guard !preview, !source.interactive, let view = web as? VisualView else { return }
        view.askInSideChat = { [weak self] in
            self?.web.isolated("return {text: window.getSelection()?.toString().slice(0, 16385)}") { [weak self] value in
                guard let self, self.window?.isVisible == true else { return }
                guard let text = value?["text"] as? String, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                      text.utf8.count <= 16384 else {
                    self.status.stringValue = "Select a short passage to ask about."
                    return
                }
                send(text)
            }
        }
    }

    private func build(_ window: NSWindow) {
        window.contentMinSize = NSSize(width: 520, height: 320)
        window.center()
        find.placeholderString = "Find in visual"
        find.target = self
        find.action = #selector(search)
        find.sendsWholeSearchString = true
        find.widthAnchor.constraint(equalToConstant: 160).isActive = true
        status.font = .systemFont(ofSize: 12)
        status.lineBreakMode = .byTruncatingTail
        status.setContentHuggingPriority(.defaultLow, for: .horizontal)
        status.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let controls = NSStackView(views: [
            status, find, NSButton(title: "−", target: self, action: #selector(smaller)),
            NSButton(title: "100%", target: self, action: #selector(reset)),
            NSButton(title: "+", target: self, action: #selector(larger)),
            NSButton(title: "Close", target: self, action: #selector(dismissVisual))
        ])
        controls.edgeInsets = NSEdgeInsets(top: 6, left: 12, bottom: 6, right: 12)
        controls.distribution = .fill
        let content = NSView()
        window.contentView = content
        for view in [controls, web] {
            view.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(view)
            view.leadingAnchor.constraint(equalTo: content.leadingAnchor).isActive = true
            view.trailingAnchor.constraint(equalTo: content.trailingAnchor).isActive = true
        }
        controls.topAnchor.constraint(equalTo: content.topAnchor).isActive = true
        web.topAnchor.constraint(equalTo: controls.bottomAnchor).isActive = true
        web.bottomAnchor.constraint(equalTo: content.bottomAnchor).isActive = true
    }

    func begin(_ reply: ((Reply) -> Void)? = nil) {
        callback = reply
        #if BROWSER_TESTS
        window?.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        window?.orderBack(nil)
        #else
        if preview { window?.orderBack(nil) } else { showWindow(nil) }
        #endif
        timeout = Timer.scheduledTimer(withTimeInterval: 9, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.finish(.error("The visual took too long to load.")) }
        }
        source.load(in: web, ready: { [weak self] in self?.timeout != nil }) { [weak self] in
            self?.finish(.error("Couldn’t isolate this visual."))
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        if !started && action.targetFrame?.isMainFrame == true && action.request.url == source.url {
            started = true
            decisionHandler(.allow)
        } else {
            decisionHandler(.cancel)
        }
    }

    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping ([URL]?) -> Void) {
        completionHandler(nil)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard preview else { finish(.success([:])); return }
        let measure = """
        const box = document.body?.getBoundingClientRect();
        const bottom = box ? box.bottom + (parseFloat(getComputedStyle(document.body).marginBottom) || 0) : 0;
        const scroll = document.documentElement.scrollHeight;
        const missingImages = [];
        for (let i = 0; i < Math.min(document.images.length, 250) && missingImages.length < 16; i++) {
          const image = document.images[i];
          if (!image.naturalWidth) missingImages.push(image.alt.trim().slice(0, 120) || "Image " + (i + 1));
        }
        return {text: (document.body?.innerText || '').slice(0, 16000),
          missingImages, scripted: document.scripts.length > 0,
          height: Math.max(1, Math.ceil(bottom), scroll > innerHeight ? scroll : 0)};
        """
        web.isolated(measure) { [weak self] info in
            guard let self, self.timeout != nil else { return }
            guard let text = info?["text"] as? String, let height = info?["height"] as? Int else {
                self.finish(.error("Couldn’t measure the visual."))
                return
            }
            let visible = min(4000, max(80, height))
            self.window?.setContentSize(NSSize(width: self.previewWidth, height: visible))
            let missing = info?["missingImages"] as? [String] ?? []
            var notes = [[String: String]]()
            if info?["scripted"] as? Bool == true {
                notes.append(["level": "warning", "text": "Scripts are disabled. Use static HTML, CSS or inline SVG."])
            }
            if !missing.isEmpty {
                notes.append(["level": "warning", "text": "Some images failed to load. Embed them using data URLs."])
            }
            let layout: [String: Any] = [
                "text": text, "width": self.previewWidth, "height": min(2000, visible),
                "capturedHeight": visible, "contentHeight": height, "truncated": height > visible,
                "missingImages": missing, "consoleMessages": notes
            ]
            self.capture(layout, pixels: max(visible, self.previewWidth))
        }
    }

    private func capture(_ layout: [String: Any], pixels: Int) {
        web.capture(nil, maxPixels: CGFloat(pixels)) { [weak self] png in
            guard let self, self.timeout != nil else { return }
            guard let png, png.count <= 4 << 20 else {
                if pixels > 980 { self.capture(layout, pixels: 980) }
                else { self.finish(.error("Couldn’t capture the visual.")) }
                return
            }
            var result = layout
            result["png"] = png.base64EncodedString()
            self.finish(.success(result))
        }
    }

    private func finish(_ result: Reply) {
        guard timeout != nil else { return }
        timeout?.invalidate()
        timeout = nil
        switch result {
        case .error(let reason):
            web.stopLoading()
            status.stringValue = reason
        case .success: status.stringValue = source.interactive ? "Interactive · Offline" : "Offline visual"
        }
        let reply = callback
        callback = nil
        reply?(result)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        finish(.error("Couldn’t display the visual."))
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        finish(.error("Couldn’t open the visual."))
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        finish(.error("WebKit stopped displaying the visual."))
        status.stringValue = "Reopen the visual to try again."
    }

    func windowWillClose(_ notification: Notification) {
        timeout?.invalidate()
        timeout = nil
        web.stopLoading()
        closed?()
    }

    func windowDidBecomeMain(_ notification: Notification) {
        guard !preview else { return }
        let bar = NSMenu()
        let app = NSMenu()
        let edit = NSMenu(title: "Edit")
        let view = NSMenu(title: "View")
        for menu in [app, edit, view] {
            let entry = NSMenuItem(title: menu.title, action: nil, keyEquivalent: "")
            bar.addItem(entry)
            entry.submenu = menu
        }
        app.addItem(withTitle: "Quit Globe Browser", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        edit.addItem(withTitle: "Find…", action: #selector(focusSearch), keyEquivalent: "f").target = self
        view.addItem(withTitle: "Zoom In", action: #selector(larger), keyEquivalent: "=").target = self
        view.addItem(withTitle: "Zoom Out", action: #selector(smaller), keyEquivalent: "-").target = self
        view.addItem(withTitle: "Actual Size", action: #selector(reset), keyEquivalent: "0").target = self
        view.addItem(withTitle: "Close", action: #selector(dismissVisual), keyEquivalent: "w").target = self
        NSApp.mainMenu = bar
    }

    @objc private func dismissVisual() { close() }
    @objc private func focusSearch() { window?.makeFirstResponder(find); find.selectText(nil) }
    @objc private func larger() { web.pageZoom = min(3, web.pageZoom + 0.1) }
    @objc private func smaller() { web.pageZoom = max(0.5, web.pageZoom - 0.1) }
    @objc private func reset() { web.pageZoom = 1 }
    @objc private func search() {
        web.find(find.stringValue, configuration: WKFindConfiguration()) { [weak self] result in
            self?.status.stringValue = result.matchFound ? "Offline visual" : "No matching text."
        }
    }
}
