import WebKit

private final class PreviewWindow: NSWindow {
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard attachedSheet == nil, let browser = windowController as? BrowserWindow else {
            return super.performKeyEquivalent(with: event)
        }
        if let binding = browser.bindings.first(where: { $0.matches(event) }) {
            browser.performShortcut(binding.command)
            return true
        }
        let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
        let key = event.charactersIgnoringModifiers ?? ""
        if modifiers == .command, let number = Int(key), (1...9).contains(number) {
            let index = number == 9 ? browser.tabs.count - 1 : number - 1
            if browser.tabs.indices.contains(index) { browser.select(browser.tabs[index]) }
            return true
        }
        if modifiers == [.command, .shift], ["{", "[", "}", "]"].contains(key) {
            browser.cycle(["{", "["].contains(key) ? -1 : 1)
            return true
        }
        if event.keyCode == 48 && (modifiers == .control || modifiers == [.control, .shift]) {
            browser.cycle(modifiers.contains(.shift) ? -1 : 1)
            return true
        }
        return super.performKeyEquivalent(with: event)
    }
}

@MainActor
final class Tab {
    let id = UUID()
    private let profiles: Profiles
    private let profileID: UUID?
    var profile: Profile? { profileID.flatMap(profiles.profile) }
    let local: LocalPage?
    let web: WKWebView
    var observations = [NSKeyValueObservation]()
    var requested: URL?
    var error: String?
    var document = UUID()
    var inspectedSite: Site?

    init(_ profile: Profile?, profiles: Profiles, local: LocalPage?) {
        self.profiles = profiles
        profileID = profile?.id
        self.local = local
        if let local { web = local.source.view(); return }
        let config = WKWebViewConfiguration()
        config.websiteDataStore = profiles.store(for: profile)
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        web = WKWebView(frame: .zero, configuration: config)
        web.allowsBackForwardNavigationGestures = true
    }

    var title: String {
        if let local { return local.name }
        let name = web.title.flatMap { $0.isEmpty ? nil : $0 } ?? web.url?.host ?? requested?.host ?? "New Tab"
        return String(name.prefix(100)).replacingOccurrences(of: "\n", with: " ")
    }
}

@MainActor
final class Stage: NSView {
    var settings = Settings() { didSet { needsLayout = true } }
    private let welcome = NSStackView()

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        welcome.orientation = .vertical
        welcome.spacing = 10
        let title = NSTextField(labelWithString: "Preview a page")
        title.font = .systemFont(ofSize: 19, weight: .semibold)
        let detail = NSTextField(labelWithString: "Enter a dev server address or website in the address bar.")
        detail.textColor = .secondaryLabelColor
        welcome.addArrangedSubview(title)
        welcome.addArrangedSubview(detail)
        welcome.translatesAutoresizingMaskIntoConstraints = false
        addSubview(welcome)
        NSLayoutConstraint.activate([
            welcome.centerXAnchor.constraint(equalTo: centerXAnchor),
            welcome.centerYAnchor.constraint(equalTo: centerYAnchor)
        ])
    }

    required init?(coder: NSCoder) { nil }

    func showWelcome(_ show: Bool) {
        welcome.isHidden = !show
        web?.isHidden = show
    }
    var web: WKWebView? {
        didSet {
            oldValue?.removeFromSuperview()
            if let web { addSubview(web) }
            needsLayout = true
        }
    }
    var selection: Selection? {
        didSet {
            oldValue?.removeFromSuperview()
            if let selection { addSubview(selection) }
            needsLayout = true
        }
    }

    override func layout() {
        super.layout()
        guard let web, bounds.width >= 1, bounds.height >= 1 else { return }
        var frame = bounds
        var scale: CGFloat = 1
        if let size = settings.viewport.size(in: settings) {
            scale = min(1, floor(bounds.width) / size.width, floor(bounds.height) / size.height)
            // WebKit truncates fractional view points. Rounding down would put a
            // 768px tablet on the wrong side of a 768px breakpoint.
            frame.size = CGSize(width: ceil(size.width * scale), height: ceil(size.height * scale))
            frame.origin = CGPoint(x: floor(bounds.midX - frame.width / 2), y: floor(bounds.midY - frame.height / 2))
        }
        let zoom = scale * CGFloat(settings.zoom) / 100
        if web.pageZoom != zoom { web.pageZoom = zoom }
        web.frame = frame
        selection?.frame = frame
    }
}

@MainActor
final class BrowserWindow: NSWindowController, NSSearchFieldDelegate, NSWindowDelegate {
    static let maximumTabs = 10
    let thread: String
    var chatTitle: String
    let profiles: Profiles
    let stage = Stage()
    var bindings = [BrowserBinding]() {
        didSet {
            if window?.isMainWindow == true { NSApp.mainMenu = makeMenu() }
        }
    }
    var emit: ((Attachment) -> Void)?
    var closed: (() -> Void)?
    private(set) var tabs = [Tab]()
    private(set) var selected: Tab?
    private var history = [(profileID: UUID, url: URL)]()
    private let tabStrip = NSStackView()
    private(set) var address = NSTextField()
    private let status = NSTextField(labelWithString: "")
    let search = NSSearchField()
    let findBar = NSStackView()
    private lazy var back = button("chevron.left", "Back  ⌘[", #selector(goBack))
    private lazy var forward = button("chevron.right", "Forward  ⌘]", #selector(goForward))
    private lazy var refresh = button("arrow.clockwise", "Reload", #selector(reload))
    private lazy var profileButton = button("person.crop.circle", "Profiles and site data", #selector(profileMenu(_:)))
    private lazy var viewButton = button("rectangle.portrait.and.arrow.right", "Viewport and appearance", #selector(viewMenu(_:)))
    lazy var agent = NSButton(title: "Allow Agent…", target: self, action: #selector(toggleAgent))
    lazy var record = NSButton(title: "Record…", target: self, action: #selector(toggleRecording))
    var recording: Recording?
    var pendingMovie: URL?
    var grant: Grant?
    var agentSettings: Settings?
    var agentRecording: UUID?
    var waitingForLoad: LoadWait?
    var pendingDialog: PageDialog?
    var pendingClose: NSAlert?
    var evaluation: EvaluationReview?
    var pendingInteraction: ((Reply) -> Void)?
    var expiration: Timer?
    var takingSnapshot = false
    #if BROWSER_TESTS
    var testLoaded: ((Tab) -> Void)?
    #endif

    init(thread: String, title: String, profiles: Profiles, newTab: Bool = true) {
        self.thread = thread
        chatTitle = title
        self.profiles = profiles
        let screen = NSScreen.main?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1300, height: 850)
        let width = min(max(760, screen.width * 0.53), 1200)
        let height = min(max(480, screen.height - 68), 1050)
        let rect = NSRect(x: screen.maxX - width - 16, y: screen.midY - height / 2, width: width, height: height)
        let window = PreviewWindow(contentRect: rect, styleMask: [.titled, .closable, .resizable, .miniaturizable],
                              backing: .buffered, defer: false)
        window.title = "Globe Browser"
        window.isReleasedWhenClosed = false
        window.tabbingMode = .disallowed
        window.contentMinSize = NSSize(width: 720, height: 420)
        super.init(window: window)
        window.delegate = self
        build(window)
        if newTab { self.newTab() }
    }

    required init?(coder: NSCoder) { nil }

    private func button(_ symbol: String, _ label: String, _ action: Selector) -> NSButton {
        let image = NSImage(systemSymbolName: symbol, accessibilityDescription: label)
            ?? NSImage(systemSymbolName: "ellipsis", accessibilityDescription: label)!
        let button = NSButton(image: image, target: self, action: action)
        button.bezelStyle = .texturedRounded
        button.toolTip = label
        button.setAccessibilityLabel(label)
        button.setContentHuggingPriority(.required, for: .horizontal)
        return button
    }

    private func row(_ views: [NSView], in stack: NSStackView) {
        stack.orientation = .horizontal
        stack.distribution = .fill
        stack.spacing = 5
        stack.edgeInsets = NSEdgeInsets(top: 4, left: 9, bottom: 4, right: 9)
        for view in views { stack.addArrangedSubview(view) }
    }

    private func build(_ window: NSWindow) {
        let root = NSStackView()
        root.orientation = .vertical
        root.alignment = .leading
        root.spacing = 0
        root.translatesAutoresizingMaskIntoConstraints = false
        let host = NSView()
        window.contentView = host
        host.addSubview(root)
        NSLayoutConstraint.activate([
            root.topAnchor.constraint(equalTo: host.topAnchor),
            root.bottomAnchor.constraint(equalTo: host.bottomAnchor),
            root.leadingAnchor.constraint(equalTo: host.leadingAnchor),
            root.trailingAnchor.constraint(equalTo: host.trailingAnchor)
        ])
        func add(_ view: NSView) {
            root.addArrangedSubview(view)
            view.widthAnchor.constraint(equalTo: root.widthAnchor).isActive = true
        }
        let tabRow = NSStackView()
        tabStrip.orientation = .horizontal
        tabStrip.distribution = .fillEqually
        tabStrip.spacing = 3
        tabStrip.setContentHuggingPriority(.defaultLow, for: .horizontal)
        row([tabStrip, button("plus", "New tab  ⌘T", #selector(newTab)),
             button("xmark", "Close selected tab  ⌘W", #selector(closeTab))], in: tabRow)
        add(tabRow)
        let navigation = NSStackView()
        address.placeholderString = "Enter a URL, localhost:5173, or a search"
        address.bezelStyle = .roundedBezel
        address.setAccessibilityLabel("Address or search")
        address.target = self
        address.action = #selector(submit)
        address.delegate = self
        address.setContentHuggingPriority(.defaultLow, for: .horizontal)
        address.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        row([back, forward, refresh, address, profileButton, viewButton,
             button("scope", "Pick an element  ⇧⌘P", #selector(pickElement)),
             button("rectangle.dashed", "Annotate a region  ⇧⌘A", #selector(annotate)),
             button("camera", "Attach a screenshot  ⇧⌘S", #selector(screenshot)),
             button("ellipsis.circle", "More browser actions", #selector(moreMenu(_:)))], in: navigation)
        add(navigation)
        search.target = self
        search.delegate = self
        search.action = #selector(findNext)
        search.placeholderString = "Find on this page"
        search.sendsWholeSearchString = true
        search.setContentHuggingPriority(.defaultLow, for: .horizontal)
        row([search, button("chevron.up", "Previous match  ⇧⌘G", #selector(findPrevious)),
             button("chevron.down", "Next match  ⌘G", #selector(findNext)),
             button("xmark", "Close find", #selector(closeFind))], in: findBar)
        add(findBar)
        findBar.isHidden = true
        stage.wantsLayer = true
        stage.layer?.backgroundColor = NSColor.underPageBackgroundColor.cgColor
        add(stage)
        let footer = NSStackView()
        status.lineBreakMode = .byTruncatingTail
        status.font = .systemFont(ofSize: 11)
        status.setContentHuggingPriority(.defaultLow, for: .horizontal)
        status.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        status.setAccessibilityLabel("Browser status")
        agent.bezelStyle = .rounded
        agent.controlSize = .small
        agent.setContentHuggingPriority(.required, for: .horizontal)
        record.bezelStyle = .rounded
        record.controlSize = .small
        record.toolTip = "Record this tab  ⇧⌘R"
        record.setContentHuggingPriority(.required, for: .horizontal)
        row([status, record, agent], in: footer)
        add(footer)
        window.initialFirstResponder = address
    }

    func open(_ raw: String?, approval: ApprovedOpen?) -> Reply {
        guard let raw else { return .success(["open": true]) }
        guard let url = Address.parse(raw, search: nil) else {
            return .error("Only valid HTTP and HTTPS addresses can be opened.")
        }
        if approval != nil {
            guard window?.attachedSheet == nil, recording == nil else {
                return .error("Finish the current recording or dialog first.")
            }
            revoke()
        }
        let reusable = tabs.first { tab in
            (approval == nil || tab.profile != nil) && (tab.web.url == url || tab.requested == url)
        }
        if approval?.reuse != false, let reusable {
            select(reusable)
        } else if selected?.local == nil && selected?.requested == nil && selected?.web.url == nil &&
                    (approval == nil || selected?.profile != nil) {
            navigate(url)
        } else {
            let previous = selected
            addTab(profile: profiles.defaultProfile, url: url)
            if selected === previous { return .error("Close a tab before opening another.") }
        }
        guard let selected else { return .error("Couldn’t open this page.") }
        if approval != nil { message("Choose Allow Agent if you want to share this page.") }
        return .success(["open": true, "granted": false, "tabId": selected.id.uuidString,
                         "message": "The user can choose Allow Agent to share the tab."])
    }

    func addTab(profile: Profile?, url: URL? = nil, local: LocalPage? = nil) {
        if let profile, profiles.removing == profile.id || !profiles.settings.profiles.contains(profile) {
            message("This profile is no longer available.", error: true)
            return
        }
        guard tabs.count < Self.maximumTabs else {
            message("Close a tab before opening another.", error: true)
            return
        }
        let tab = Tab(profile, profiles: profiles, local: local)
        tabs.append(tab)
        tab.web.navigationDelegate = self
        tab.web.uiDelegate = self
        let update: (WKWebView) -> Void = { [weak self, weak tab] _ in
            guard let self, let tab, self.tabs.contains(where: { $0 === tab }) else { return }
            if tab === self.selected {
                if let evaluation = self.evaluation, tab.web.isLoading || tab.web.url != evaluation.url {
                    self.cancelEvaluation()
                }
                self.updateToolbar()
            }
            self.updateTabLabels()
        }
        tab.observations = [
            tab.web.observe(\.title) { view, _ in update(view) },
            tab.web.observe(\.url) { view, _ in update(view) },
            tab.web.observe(\.isLoading) { view, _ in update(view) },
            tab.web.observe(\.canGoBack) { view, _ in update(view) },
            tab.web.observe(\.canGoForward) { view, _ in update(view) }
        ]
        let button = NSButton(title: "", target: self, action: #selector(switchTo(_:)))
        button.bezelStyle = .texturedRounded
        button.setButtonType(.pushOnPushOff)
        button.cell?.lineBreakMode = .byTruncatingTail
        button.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        tabStrip.addArrangedSubview(button)
        select(tab)
        if let local {
            local.source.load(in: tab.web, ready: { [weak tab] in tab?.web.navigationDelegate != nil }) { [weak self, weak tab] in
                tab?.error = "Couldn’t isolate this HTML file."
                self?.updateToolbar()
            }
        } else if let url { navigate(url) }
    }

    func select(_ tab: Tab) {
        if selected !== tab {
            recording?.stop()
            cancelPageRequests()
            revoke()
            stage.selection = nil
            findBar.isHidden = true
            selected = tab
            stage.web = tab.web
            applySettings()
        }
        window?.makeFirstResponder(tab.web)
        address.stringValue = (tab.requested ?? tab.web.url)?.absoluteString ?? ""
        if tab.local == nil && tab.requested == nil && tab.web.url == nil { focusAddress() }
        updateTabLabels()
        updateToolbar()
    }

    private func updateTabLabels() {
        for (index, tab) in tabs.enumerated() {
            guard let button = tabStrip.arrangedSubviews[index] as? NSButton else { continue }
            button.tag = index
            button.title = (tab.local != nil ? "File · " : tab.profile == nil ? "Private · " : "") + tab.title
            button.toolTip = button.title
            button.state = tab === selected ? .on : .off
        }
    }

    func updateToolbar() {
        guard let tab = selected else { return }
        let web = tab.web
        let settings = agentSettings ?? profiles.settings
        stage.showWelcome(tab.local == nil && web.url == nil && tab.requested == nil && !web.isLoading)
        window?.title = "\(tab.title) — \(chatTitle.isEmpty ? "Globe Browser" : chatTitle)"
        if address.currentEditor() == nil {
            address.stringValue = tab.local?.name ?? (tab.error == nil ? web.url ?? tab.requested : tab.requested ?? web.url)?.absoluteString ?? ""
        }
        back.isEnabled = web.canGoBack
        forward.isEnabled = web.canGoForward
        refresh.image = NSImage(systemSymbolName: web.isLoading ? "xmark" : "arrow.clockwise", accessibilityDescription: nil)
        refresh.isEnabled = tab.local == nil
        refresh.toolTip = web.isLoading ? "Stop" : "Reload"
        refresh.setAccessibilityLabel(refresh.toolTip)
        record.isEnabled = recording != nil || Site(web.url) != nil
        agent.title = grant == nil ? "Allow Agent…" : "Take Control"
        agent.contentTintColor = grant == nil ? nil : .systemOrange
        agent.isEnabled = grant != nil || (Site(web.url) != nil && !web.isLoading)
        if let error = tab.error {
            message(error, error: true)
        } else if tab.local != nil {
            message("Local HTML   ·   Offline, scripts disabled   ·   Reopen the file to refresh")
        } else if grant != nil {
            message("Agent has control of this tab. Choose Take Control to stop access.")
        } else if profiles.persistenceError {
            message("Settings could not be saved. New profiles are temporary.", error: true)
        } else if web.isLoading {
            message("Loading…")
        } else {
            var details = [tab.profile?.name ?? "Private tab"]
            if let size = settings.viewport.size(in: settings) {
                details.append("\(Int(size.width)) × \(Int(size.height))")
            }
            if settings.zoom != 100 { details.append("\(settings.zoom)%") }
            message(details.joined(separator: "   ·   "))
        }
    }

    func message(_ text: String, error: Bool = false) {
        status.stringValue = text
        status.toolTip = text
        status.textColor = error ? .systemRed : .secondaryLabelColor
    }

    func applySettings() {
        let settings = profiles.settings
        stage.settings = agentSettings ?? settings
        for tab in tabs {
            let current = tab === selected ? agentSettings ?? settings : settings
            tab.web.appearance = current.appearance.style
        }
        updateToolbar()
    }

    @objc func newTab() { addTab(profile: profiles.defaultProfile) }
    @objc func privateTab() { addTab(profile: nil) }
    @objc func focusAddress() {
        revoke()
        window?.makeFirstResponder(address)
        address.selectText(nil)
    }

    @objc func closeTab() {
        if let recording { recording.stop(); return }
        guard let tab = selected, let index = tabs.firstIndex(where: { $0 === tab }) else { return }
        if let profile = tab.profile, let url = tab.web.url ?? tab.requested, Address.allowed(url) {
            history.append((profile.id, url))
            if history.count > 10 { history.removeFirst() }
        }
        cancelPageRequests()
        revoke()
        tab.web.stopLoading()
        tab.web.navigationDelegate = nil
        tab.web.uiDelegate = nil
        tab.observations.removeAll()
        tabs.remove(at: index)
        let button = tabStrip.arrangedSubviews[index]
        tabStrip.removeArrangedSubview(button)
        button.removeFromSuperview()
        selected = nil
        if tabs.isEmpty {
            // AppKit disables performClose while a sheet is finishing.
            window?.close()
        } else {
            select(tabs[min(index, tabs.count - 1)])
        }
    }

    @objc func reopenTab() {
        history.removeAll { profiles.profile($0.profileID) == nil }
        guard tabs.count < Self.maximumTabs, let last = history.popLast(),
              let profile = profiles.profile(last.profileID) else {
            message("No closed tabs to reopen, or the tab limit was reached.")
            return
        }
        addTab(profile: profile, url: last.url)
    }

    @objc private func switchTo(_ sender: NSButton) {
        if tabs.indices.contains(sender.tag) { select(tabs[sender.tag]) }
    }

    func cycle(_ direction: Int) {
        guard let index = tabs.firstIndex(where: { $0 === selected }) else { return }
        select(tabs[(index + tabs.count + direction) % tabs.count])
    }

    @objc func nextTab() { cycle(1) }
    @objc func previousTab() { cycle(-1) }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if let recording { recording.stop(); return false }
        return true
    }

    func discardCapture() {
        recording?.cancel()
        if let pendingMovie { try? FileManager.default.removeItem(at: pendingMovie) }
        pendingMovie = nil
    }

    func windowWillClose(_ notification: Notification) {
        discardCapture()
        cancelPageRequests()
        revoke()
        for tab in tabs {
            tab.web.stopLoading()
            tab.observations.removeAll()
            tab.web.navigationDelegate = nil
            tab.web.uiDelegate = nil
        }
        closed?()
    }

    func windowDidMiniaturize(_ notification: Notification) {
        revoke()
        recording?.stop()
    }

    func windowDidBecomeMain(_ notification: Notification) {
        for window in NSApp.windows {
            if let other = window.windowController as? BrowserWindow, other !== self { other.revoke() }
        }
        NSApp.mainMenu = makeMenu()
        applySettings()
    }

    override func cancelOperation(_ sender: Any?) {
        if stage.selection != nil {
            stage.selection = nil
            window?.makeFirstResponder(selected?.web)
            updateToolbar()
        } else if !findBar.isHidden {
            closeFind()
        } else {
            selected?.web.stopLoading()
        }
    }
}
