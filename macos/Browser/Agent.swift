import WebKit

extension BrowserWindow {
    @objc func toggleAgent() {
        if grant != nil {
            revoke()
            return
        }
        guard let tab = selected, let site = Site(tab.web.url), let window,
              window.attachedSheet == nil, !tab.web.isLoading else { return }
        let document = tab.document
        let alert = NSAlert()
        alert.messageText = "Allow the agent to control this tab?"
        alert.informativeText = "For five minutes, the agent in “\(chatTitle)” can inspect and screenshot \(site.label), click controls, enter text, dismiss page dialogs, scroll, change the viewport and navigate within this site. You approve dialog answers, recordings, JavaScript on local development pages and closing the tab. The agent can see signed-in content and make changes. Choose Take Control to end access immediately."
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Allow Agent")
        alert.beginSheetModal(for: window) { [weak self, weak tab] result in
            guard let self, let tab, let window = self.window, result == .alertSecondButtonReturn,
                  window.isVisible, !window.isMiniaturized, tab === self.selected, tab.document == document,
                  Site(tab.web.url) == site, !tab.web.isLoading else { return }
            self.allow(tab: tab, site: site)
        }
    }

    func allow(tab: Tab, site: Site) {
        revoke()
        stage.selection = nil
        let current = Grant(tab: tab.id, site: site, now: ProcessInfo.processInfo.systemUptime)
        grant = current
        expiration = Timer.scheduledTimer(withTimeInterval: Grant.duration, repeats: false) { [weak self] _ in
            DispatchQueue.main.async {
                if self?.grant?.id == current.id { self?.revoke() }
            }
        }
        updateToolbar()
    }

    func revoke() {
        guard grant != nil else { return }
        grant = nil
        expiration?.invalidate()
        expiration = nil
        cancelPageRequests()
        pendingInteraction?(.error("Agent access ended."))
        if agentRecording != nil { recording?.stop() }
        waitingForLoad?.cancel()
        selected?.web.isolated("globalThis.orbitEndWait?.(); globalThis.orbitReferences?.clear(); return {};") { _ in }
        agentSettings = nil
        applySettings()
    }

    func permitted(_ tab: Tab, allowing sheet: NSWindow? = nil) -> Bool {
        guard selected === tab, let grant, let window, window.isVisible, !window.isMiniaturized,
              window.attachedSheet == nil || window.attachedSheet === sheet else { return false }
        return grant.permits(tab: tab.id, page: tab.web.url, now: ProcessInfo.processInfo.systemUptime)
    }

    func status(_ tab: Tab) -> Reply {
        let web = tab.web
        let settings = agentSettings ?? profiles.settings
        let visibleTabs: [[String: Any]] = tabs.compactMap { current in
            guard current === tab else {
                if current.profile == nil { return nil }
                return ["tabId": current.id.uuidString, "active": false, "shared": false]
            }
            return ["tabId": current.id.uuidString, "active": true, "shared": true,
                    "url": Address.shareable(web.url) ?? "", "title": tab.title]
        }
        let viewport = ["width": Int(web.bounds.width / web.pageZoom), "height": Int(web.bounds.height / web.pageZoom)]
        var state: [String: Any] = ["open": true, "granted": true, "loading": web.isLoading,
                                    "url": Address.shareable(web.url) ?? "", "title": tab.title,
                                    "tabId": tab.id.uuidString, "tabs": visibleTabs, "viewport": viewport,
                                    "colorScheme": settings.appearance.rawValue.lowercased(),
                                    "canGoBack": web.canGoBack, "canGoForward": web.canGoForward,
                                    "recording": recording != nil]
        if let dialog = pendingDialog {
            state["dialog"] = dialog.status
            state["awaitingUser"] = true
        }
        return .success(state)
    }

    func preview(_ action: Preview, tabID: UUID? = nil, respond: @escaping (Reply) -> Void) {
        let sheet: NSWindow?
        if case .evaluate = action { sheet = evaluation?.sheet }
        else { sheet = pendingDialog?.sheet.window }
        guard let tab = selected, let grant, permitted(tab, allowing: sheet) else {
            if action.asksForState {
                respond(.success(["open": true, "granted": false, "tabs": [],
                                  "awaitingUser": window?.attachedSheet != nil]))
            } else {
                respond(.error("Open the page in this thread and choose Allow Agent in Globe Browser."))
            }
            return
        }
        guard tabID == nil || tabID == tab.id else {
            respond(.error("The requested tab is not the active shared tab."))
            return
        }
        let web = tab.web
        if action.asksForState { respond(status(tab)); return }
        if case let .dialog(id, accept, text) = action {
            guard tabID == tab.id, let dialog = pendingDialog, dialog.id == id,
                  dialog.document == tab.document, dialog.grantID == grant.id,
                  window?.attachedSheet === dialog.sheet.window else {
                respond(.error("That dialog is no longer active."))
                return
            }
            if accept { respond(dialog.propose(text)) }
            else {
                cancelPageRequests()
                respond(.success(["dismissed": true]))
            }
            return
        }
        guard pendingDialog == nil, pendingInteraction == nil else {
            respond(.error("Finish the pending browser action or dialog first."))
            return
        }
        if case .close = action {
            guard tabID == tab.id else { respond(.error("Choose the active shared tab.")); return }
            respond(requestClose(tab, grant: grant))
            return
        }
        if case let .waitFor(check) = action, web.isLoading {
            guard waitingForLoad == nil else { respond(.error("A wait is already running.")); return }
            waitingForLoad = LoadWait(web, timeout: check.timeoutMs ?? 6000) { [weak self] remaining in
                guard let self else { return }
                self.waitingForLoad = nil
                if let tab = self.selected, self.pendingDialog != nil, self.grant?.id == grant.id,
                   self.permitted(tab, allowing: self.pendingDialog?.sheet.window) {
                    respond(self.status(tab))
                    return
                }
                guard let remaining, self.grant?.id == grant.id else {
                    respond(.error("The page did not load in time or access ended."))
                    return
                }
                var next = check
                next.timeoutMs = remaining
                self.preview(.waitFor(next), tabID: tabID, respond: respond)
            }
            return
        }
        if case .recordingStop = action {
            guard let recording, agentRecording == grant.id else {
                respond(.error("The agent has no active recording."))
                return
            }
            recording.stop()
            respond(.success(["stopping": true, "message": "The user chooses where to save the recording."]))
            return
        }
        guard !web.isLoading else { respond(.error("The page is loading.")); return }
        let document = tab.document
        let finish: (Reply) -> Void = { [weak self, weak tab] reply in
            guard let self, let tab, self.grant?.id == grant.id,
                  self.permitted(tab, allowing: self.pendingDialog?.sheet.window), tab.document == document else {
                respond(.error("The page changed or agent access ended."))
                return
            }
            respond(reply)
        }
        switch action {
        case .status, .list, .recordingStop, .dialog, .close: break
        case .evaluate(let request):
            guard tabID == tab.id, tab.local == nil, tab.error == nil,
                  ["localhost", "127.0.0.1", "[::1]"].contains(Site.urlHost(grant.site.host)) else {
                respond(.error("Choose the active shared tab on a local development site."))
                return
            }
            evaluate(request, tab: tab, grant: grant, respond: respond)
        case .back, .forward:
            let item: WKBackForwardListItem?
            if case .back = action { item = web.backForwardList.backItem }
            else { item = web.backForwardList.forwardItem }
            guard let item, Site(item.url) == grant.site else {
                respond(.error("There is no history entry on the shared site in that direction."))
                return
            }
            web.go(to: item)
            respond(.success(["navigating": true]))
        case .reload:
            web.reload()
            respond(.success(["navigating": true]))
        case .navigate(let raw):
            guard let url = Address.parse(raw, search: nil), Site(url) == grant.site else {
                respond(.error("The requested URL is outside the granted site."))
                return
            }
            navigate(url)
            respond(.success(["navigating": true, "url": Address.shareable(url) ?? ""]))
        case .recordingStart:
            guard recording == nil else { respond(.error("This tab is already recording.")); return }
            requestRecording(by: grant.id)
            respond(.success(["awaitingUser": true, "recording": false, "maxDurationSeconds": 60]))
        case .setAppearance(let appearance):
            var settings = agentSettings ?? profiles.settings
            settings.appearance = appearance
            agentSettings = settings
            applySettings()
            respond(status(tab))
        case .resize(let size):
            var settings = agentSettings ?? profiles.settings
            settings.zoom = 100
            settings.rotated = false
            switch size.mode {
            case .fill: settings.viewport = .fill
            case .preset:
                guard size.preset == "phone" || size.preset == "tablet" else {
                    respond(.error("Use a phone or tablet preset."))
                    return
                }
                settings.viewport = size.preset == "phone" ? .phone : .tablet
                settings.rotated = size.orientation == "landscape"
            case .freeform:
                guard let width = size.width, let height = size.height,
                      (240...4096).contains(width), (240...4096).contains(height) else {
                    respond(.error("Width and height must be 240–4096 pixels."))
                    return
                }
                settings.viewport = .custom
                settings.width = width
                settings.height = height
            }
            agentSettings = settings
            applySettings()
            stage.layoutSubtreeIfNeeded()
            respond(status(tab))
        case .screenshot:
            let complete = interruptible(finish)
            web.capture(nil, maxPixels: 980) { png in
                guard let png, png.count <= 4 << 20 else {
                    complete(.error("Couldn’t capture this page."))
                    return
                }
                complete(.success(["png": png.base64EncodedString()]))
            }
        case .snapshot:
            let complete = interruptible(finish)
            web.isolated(Self.snapshotScript, arguments: ["site": grant.site.label, "token": grant.id.uuidString + "-" + UUID().uuidString]) { value in
                guard let value else { complete(.error("The page could not be inspected.")); return }
                complete(.success(value))
            }
        case .act(let interaction): web.act(interaction, grant: grant, finish: interruptible(finish))
        case .waitFor(let check): web.waitFor(check, grant: grant, finish: interruptible(finish))
        }
    }

    // A page dialog suspends the script that opened it. Return its status now
    // so the next tool can answer it, and ignore the script's eventual reply.
    func interruptible(_ finish: @escaping (Reply) -> Void) -> (Reply) -> Void {
        var delivered = false
        let once: (Reply) -> Void = { [weak self] reply in
            guard !delivered else { return }
            delivered = true
            self?.pendingInteraction = nil
            finish(reply)
        }
        pendingInteraction = once
        return once
    }

    // References stay in WebKit's isolated world. A fresh snapshot, document
    // replacement or new grant invalidates old handles. Never read form values.
    private static let snapshotScript = #"""
    if (location.origin !== new URL(site).origin || !document.body) return null;
    const refs = new Map();
    const nodes = [];
    const tree = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT);
    const roles = {A:"link", BUTTON:"button", H1:"heading", H2:"heading", H3:"heading",
      H4:"heading", INPUT:"textbox", TEXTAREA:"textbox", SELECT:"combobox", LABEL:"label", P:"paragraph"};
    let visited = 0;
    while (nodes.length < 250 && visited++ < 4000 && tree.nextNode()) {
      const el = tree.currentNode;
      const role = (el.getAttribute("role") || roles[el.tagName] || (el.draggable ? "draggable" : "")).slice(0, 40);
      if (!role || el.matches("input[type=hidden],input[type=password],input[type=file]") ||
          el.closest("[hidden],[aria-hidden=true],[inert],[contenteditable]") ||
          !el.getClientRects().length || getComputedStyle(el).visibility !== "visible") continue;
      const label = el.getAttribute("aria-label") || el.getAttribute("placeholder") ||
        el.labels?.[0]?.innerText || (el.matches("input,textarea,select") ? "" : el.innerText) || "";
      const entry = {role, name: label.slice(0, 220).trim()};
      if (el.matches("a[href],button,input,textarea,select,[draggable=true],[role=button],[role=link],[role=checkbox],[role=listitem],[role=option]") &&
          !el.matches(":disabled,[aria-disabled=true]")) {
        entry.ref = token + "-" + nodes.length;
        entry.locator = "aria-ref=" + entry.ref;
        refs.set(entry.ref, el);
      }
      if (el.tagName === "SELECT") {
        entry.options = Array.from(el.options).slice(0, 32).map(option => option.label.slice(0, 64));
      }
      if (entry.name || entry.ref) nodes.push(entry);
    }
    globalThis.orbitReferences = refs;
    return {nodes, truncated: nodes.length >= 250 || visited >= 4000, title: document.title.slice(0, 180)};
    """#
}
