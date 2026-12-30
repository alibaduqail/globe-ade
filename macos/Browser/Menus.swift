import WebKit

extension BrowserWindow {
    func performShortcut(_ command: BrowserCommand) {
        guard let window, window.attachedSheet == nil else { return }
        switch command {
        case .toggle:
            if !window.isVisible || window.isMiniaturized {
                window.makeKeyAndOrderFront(nil)
                return
            }
            guard recording == nil, pendingMovie == nil else {
                message("Finish the recording before hiding the preview.")
                return
            }
            revoke()
            window.orderOut(nil)
            if NSApp.mainWindow == nil { NSApp.mainMenu = makeMenu() }
        case .refresh: reload()
        case .focusUrl: focusAddress()
        case .zoomIn: zoomIn()
        case .zoomOut: zoomOut()
        case .resetZoom: resetZoom()
        case .find: showFind()
        }
    }

    @objc private func browserShortcut(_ sender: NSMenuItem) {
        if let name = sender.representedObject as? String, let command = BrowserCommand(rawValue: name) {
            performShortcut(command)
        }
    }

    private func shortcut(_ menu: NSMenu, _ title: String, _ command: BrowserCommand) {
        let binding = bindings.first { $0.command == command }
        item(menu, title, #selector(browserShortcut(_:)), key: binding?.equivalent ?? "",
             modifiers: binding?.modifiers ?? []).representedObject = command.rawValue
    }

    @discardableResult
    private func item(_ menu: NSMenu, _ title: String, _ action: Selector, key: String = "",
                      modifiers: NSEvent.ModifierFlags = [.command], checked: Bool = false) -> NSMenuItem {
        let result = menu.addItem(withTitle: title, action: action, keyEquivalent: key)
        result.target = self
        result.keyEquivalentModifierMask = modifiers
        result.state = checked ? .on : .off
        return result
    }

    func makeMenu() -> NSMenu {
        let root = NSMenu()
        func section(_ title: String) -> NSMenu {
            let menu = NSMenu(title: title)
            let entry = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            entry.submenu = menu
            root.addItem(entry)
            return menu
        }
        let app = section("Globe Browser")
        app.addItem(withTitle: "Hide Globe Browser", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        app.addItem(withTitle: "Quit Globe Browser", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let file = section("File")
        item(file, "New Tab", #selector(newTab), key: "t")
        item(file, "New Private Tab", #selector(privateTab), key: "n", modifiers: [.command, .shift])
        item(file, "Reopen Closed Tab", #selector(reopenTab), key: "t", modifiers: [.command, .shift])
        item(file, "Close Tab", #selector(closeTab), key: "w")
        shortcut(file, window?.isVisible == true ? "Hide Preview" : "Show Preview", .toggle)
        let edit = section("Edit")
        edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "Z")
        edit.addItem(.separator())
        edit.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        edit.addItem(.separator())
        shortcut(edit, "Find…", .find)
        item(edit, "Find Next", #selector(findNext), key: "g")
        item(edit, "Find Previous", #selector(findPrevious), key: "g", modifiers: [.shift, .command])
        let page = section("Page")
        shortcut(page, "Open Location…", .focusUrl)
        item(page, "Back", #selector(goBack), key: "[")
        item(page, "Forward", #selector(goForward), key: "]")
        shortcut(page, "Reload or Stop", .refresh)
        item(page, "Next Tab", #selector(nextTab), key: "\t", modifiers: [.control])
        item(page, "Previous Tab", #selector(previousTab), key: "\t", modifiers: [.control, .shift])
        page.addItem(.separator())
        shortcut(page, "Zoom In", .zoomIn)
        shortcut(page, "Zoom Out", .zoomOut)
        shortcut(page, "Actual Size", .resetZoom)
        item(page, "Keep Window on Top", #selector(toggleFloating), checked: window?.level == .floating)
        item(page, "Web Inspector…", #selector(inspector), key: "i", modifiers: [.command, .option])
        let share = section("Capture")
        item(share, "Pick Element", #selector(pickElement), key: "p", modifiers: [.command, .shift])
        item(share, "Annotate Region", #selector(annotate), key: "a", modifiers: [.command, .shift])
        item(share, "Attach Screenshot", #selector(screenshot), key: "s", modifiers: [.command, .shift])
        item(share, "Record or Stop", #selector(toggleRecording), key: "r", modifiers: [.command, .shift])
        return root
    }

    private func show(_ menu: NSMenu, at sender: NSButton) {
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: sender.bounds.maxY + 3), in: sender)
    }

    @objc private func toggleFloating() {
        guard let window else { return }
        window.level = window.level == .floating ? .normal : .floating
        if window.isMainWindow { NSApp.mainMenu = makeMenu() }
    }

    @objc func moreMenu(_ sender: NSButton) {
        let menu = NSMenu()
        shortcut(menu, "Find on Page…", .find)
        item(menu, "Reopen Closed Tab", #selector(reopenTab), key: "t", modifiers: [.command, .shift])
        item(menu, "New Private Tab", #selector(privateTab))
        item(menu, "Keep Window on Top", #selector(toggleFloating), checked: window?.level == .floating)
        item(menu, "Open in Default Browser", #selector(openExternally))
        item(menu, "Copy Page Address", #selector(copyAddress))
        item(menu, "Web Inspector…", #selector(inspector))
        menu.addItem(.separator())
        menu.addItem(withTitle: "Search Engine", action: nil, keyEquivalent: "")
        for (i, search) in Search.allCases.enumerated() {
            item(menu, search.rawValue, #selector(setSearch(_:)), checked: profiles.settings.search == search).tag = i
        }
        show(menu, at: sender)
    }

    @objc private func setSearch(_ sender: NSMenuItem) {
        let search = Search.allCases[sender.tag]
        if search == .custom, let window {
            let dialog = NSAlert()
            dialog.messageText = "Custom search engine"
            dialog.informativeText = "Enter a search URL with %s in the path or query for your search terms."
            let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 360, height: 25))
            field.placeholderString = "https://search.example.com/?q=%s"
            field.stringValue = profiles.settings.customSearch ?? ""
            dialog.accessoryView = field
            dialog.window.initialFirstResponder = field
            dialog.addButton(withTitle: "Save")
            dialog.addButton(withTitle: "Cancel")
            dialog.beginSheetModal(for: window) { [weak self] response in
                guard let self, response == .alertFirstButtonReturn else { return }
                let pattern = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
                guard Search.validTemplate(pattern) else {
                    self.message("Enter a valid URL with %s after the host.", error: true)
                    return
                }
                self.profiles.configure { $0.customSearch = pattern; $0.search = .custom }
                self.message("Custom search engine saved.")
            }
            return
        }
        profiles.configure { $0.search = search }
        message("Search with \(search.rawValue)")
    }

    @objc private func openExternally() {
        guard let url = selected?.web.url, Address.allowed(url) else { return }
        let workspace = NSWorkspace.shared
        guard let application = workspace.urlForApplication(toOpen: url),
              Address.isOtherBrowser(Bundle(url: application)?.bundleIdentifier) else {
            message("Choose Copy Page Address to open this page in another browser.")
            return
        }
        // Pin the checked handler. The system default can change before Launch Services opens the URL.
        Task { [weak self] in
            do { _ = try await workspace.open([url], withApplicationAt: application, configuration: .init()) }
            catch { self?.message("Couldn’t open the page in your default browser.", error: true) }
        }
    }

    @objc private func copyAddress() {
        guard let url = selected?.web.url, Address.allowed(url) else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(url.absoluteString, forType: .string)
        message("Copied the page address.")
    }

    @objc func inspector() {
        guard let window else { return }
        let dialog = NSAlert()
        dialog.messageText = "Inspect in Safari"
        if #available(macOS 13.3, *) {
            guard let tab = selected, let site = Site(tab.web.url) else { message("Open a page first."); return }
            if tab.web.isInspectable {
                tab.inspectedSite = nil
                tab.web.isInspectable = false
                message("Web Inspector access ended.")
                return
            }
            tab.inspectedSite = site
            tab.web.isInspectable = true
            dialog.informativeText = "In Safari’s Advanced settings, enable features for web developers. In the Develop menu, choose this Mac, then the page under Globe Browser. Choose Web Inspector again to end inspection."
        } else {
            dialog.informativeText = "Inspecting a preview page requires macOS 13.3 or later."
        }
        dialog.beginSheetModal(for: window)
    }

    @objc func profileMenu(_ sender: NSButton) {
        show(profilesMenu(), at: sender)
    }

    func profilesMenu() -> NSMenu {
        let menu = NSMenu()
        let available = profiles.settings.profiles.filter { $0.id != profiles.removing }
        func group(_ title: String, _ action: Selector, choices: [Profile], checked: Profile? = nil) {
            let submenu = NSMenu()
            menu.addItem(withTitle: title, action: nil, keyEquivalent: "").submenu = submenu
            for profile in choices {
                item(submenu, profile.name, action, checked: profile == checked).representedObject = profile.id
            }
        }
        menu.addItem(withTitle: "Open a Tab Using", action: nil, keyEquivalent: "")
        for profile in available {
            item(menu, profile.name, #selector(openProfile(_:)),
                 checked: profile == selected?.profile).representedObject = profile.id
        }
        item(menu, "Private Tab", #selector(privateTab), checked: selected?.profile == nil && selected?.local == nil)
        menu.addItem(.separator())
        if profiles.canAdd { item(menu, "Create Profile…", #selector(createProfile)) }
        if #available(macOS 14.0, *), available.count > 1 {
            let custom = available.filter { !$0.builtIn }
            group("Default Profile", #selector(makeDefault(_:)), choices: available, checked: profiles.defaultProfile)
            group("Rename Profile…", #selector(renameProfile(_:)), choices: custom)
            if profiles.removing == nil && !profiles.persistenceError {
                group("Delete Profile…", #selector(deleteProfile(_:)), choices: custom)
            }
        }
        if available.count == 1, let profile = available.first {
            item(menu, "Site Data…", #selector(siteData(_:))).representedObject = profile.id
        } else {
            group("Site Data…", #selector(siteData(_:)), choices: available)
        }
        return menu
    }

    private func menuProfile(_ sender: NSMenuItem) -> Profile? {
        guard let id = sender.representedObject as? UUID, id != profiles.removing else { return nil }
        return profiles.profile(id)
    }

    private func usingProfile(_ profile: Profile) -> [BrowserWindow] {
        NSApp.windows.compactMap { $0.windowController as? BrowserWindow }.filter { browser in
            browser.tabs.contains { $0.profile?.id == profile.id }
        }
    }

    @available(macOS 14.0, *)
    @objc private func deleteProfile(_ sender: NSMenuItem) {
        guard let window, window.attachedSheet == nil, let profile = menuProfile(sender), !profile.builtIn else { return }
        guard usingProfile(profile).isEmpty else {
            message("Close every tab using this profile first.", error: true)
            return
        }
        let alert = NSAlert()
        alert.messageText = "Delete \(profile.name)?"
        alert.informativeText = "This permanently removes its cookies and stored website data."
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Delete Profile").hasDestructiveAction = true
        alert.beginSheetModal(for: window) { [weak self] result in
            guard let self, result == .alertSecondButtonReturn else { return }
            guard self.usingProfile(profile).isEmpty else {
                self.message("Close every tab using this profile first.", error: true)
                return
            }
            self.profiles.remove(profile) { [weak self] success in
                self?.message(success ? "Profile deleted." : "Couldn’t delete this profile. Try again.", error: !success)
            }
        }
    }

    @objc private func openProfile(_ sender: NSMenuItem) {
        if let profile = menuProfile(sender) { addTab(profile: profile) }
    }

    @objc private func makeDefault(_ sender: NSMenuItem) {
        guard let profile = menuProfile(sender) else { return }
        profiles.makeDefault(profile)
        message("New tabs use \(profile.name).")
    }

    @objc private func createProfile() {
        if profiles.canAdd { editProfile(nil) }
    }

    @objc private func renameProfile(_ sender: NSMenuItem) {
        if let profile = menuProfile(sender), !profile.builtIn { editProfile(profile) }
    }

    private func editProfile(_ current: Profile?) {
        guard let window, window.attachedSheet == nil else { return }
        let alert = NSAlert()
        alert.messageText = current == nil ? "Create a browser profile" : "Rename browser profile"
        alert.informativeText = "Each profile keeps its own site data."
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 300, height: 24))
        field.placeholderString = "Profile name"
        field.stringValue = current?.name ?? ""
        alert.accessoryView = field
        alert.window.initialFirstResponder = field
        alert.addButton(withTitle: current == nil ? "Create" : "Save")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { [weak self] result in
            guard result == .alertFirstButtonReturn, let self else { return }
            guard let profile = self.profiles.saveProfile(current, name: field.stringValue) else {
                self.message("Choose a unique name of 1–48 characters.", error: true)
                return
            }
            if current == nil { self.addTab(profile: profile) }
            else { for browser in self.usingProfile(profile) { browser.updateToolbar() } }
        }
    }

    @objc private func siteData(_ sender: NSMenuItem) {
        guard let profile = menuProfile(sender) else { return }
        Task { [weak self, profiles] in
            let sites = await profiles.sites(in: profile)
            guard let self, let window, window.isVisible, window.attachedSheet == nil,
                  self.menuProfile(sender) == profile else { return }
            guard !sites.isEmpty else { self.message("No site data in \(profile.name)."); return }
            let alert = NSAlert()
            alert.messageText = "Site data for \(profile.name)"
            alert.informativeText = "Removing cookies, caches and other site data may sign you out of the selected site."
            let picker = NSPopUpButton(frame: NSRect(x: 0, y: 0, width: 300, height: 26))
            picker.setAccessibilityLabel("Website")
            picker.addItems(withTitles: sites)
            alert.accessoryView = picker
            alert.addButton(withTitle: "Cancel")
            alert.addButton(withTitle: "Remove Site Data").hasDestructiveAction = true
            alert.addButton(withTitle: "Clear All…")
            alert.beginSheetModal(for: window) { [weak self] result in
                if result == .alertSecondButtonReturn, let site = picker.titleOfSelectedItem {
                    self?.clear(.site(site), in: profile)
                } else if result == .alertThirdButtonReturn {
                    self?.confirmClearAll(in: profile)
                }
            }
        }
    }

    private func confirmClearAll(in profile: Profile) {
        guard let window, profiles.profile(profile.id) == profile else { return }
        let alert = NSAlert()
        alert.messageText = "Clear all site data for \(profile.name)?"
        alert.informativeText = "Websites using this profile may sign you out. Cookies, caches and stored website data will be removed."
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Clear Site Data").hasDestructiveAction = true
        alert.beginSheetModal(for: window) { [weak self] result in
            if result == .alertSecondButtonReturn { self?.clear(.all, in: profile) }
        }
    }

    private func clear(_ selection: Profiles.SiteData, in profile: Profile) {
        for browser in usingProfile(profile) { browser.revoke() }
        Task { [weak self, profiles] in
            let cleared = await profiles.clear(selection, in: profile)
            self?.message(cleared ? "Cleared site data in \(profile.name)." : "The profile or site changed. Try again.",
                          error: !cleared)
        }
    }

    @objc func viewMenu(_ sender: NSButton) {
        let menu = NSMenu()
        let settings = profiles.settings
        for (i, size) in Viewport.allCases.enumerated() {
            item(menu, size.rawValue + (size == .custom ? "…" : ""), #selector(setSize(_:)),
                 checked: size == settings.viewport).tag = i
        }
        if settings.viewport != .fill { item(menu, "Rotate", #selector(rotateViewport)) }
        menu.addItem(.separator())
        shortcut(menu, "Zoom In", .zoomIn)
        shortcut(menu, "Zoom Out", .zoomOut)
        shortcut(menu, "Actual Size", .resetZoom)
        menu.addItem(.separator())
        for (i, style) in Appearance.allCases.enumerated() {
            item(menu, style.rawValue, #selector(setAppearance(_:)), checked: style == settings.appearance).tag = i
        }
        show(menu, at: sender)
    }

    private func configure(_ changes: (inout Settings) -> Void) {
        revoke()
        profiles.configure(changes)
        applySettings()
    }

    @objc private func setAppearance(_ sender: NSMenuItem) {
        configure { $0.appearance = Appearance.allCases[sender.tag] }
    }

    @objc private func setSize(_ sender: NSMenuItem) {
        let size = Viewport.allCases[sender.tag]
        if size != .custom {
            configure { $0.viewport = size; $0.rotated = false }
            return
        }
        guard let window else { return }
        let alert = NSAlert()
        alert.messageText = "Custom viewport"
        alert.informativeText = "Enter the width and height in pixels, from 240 to 4096."
        let width = NSTextField(string: String(profiles.settings.width))
        let height = NSTextField(string: String(profiles.settings.height))
        width.setAccessibilityLabel("Width")
        height.setAccessibilityLabel("Height")
        let row = NSStackView(views: [width, NSTextField(labelWithString: "×"), height])
        row.frame.size = NSSize(width: 260, height: 28)
        alert.accessoryView = row
        alert.addButton(withTitle: "Apply")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { [weak self] result in
            guard let self, result == .alertFirstButtonReturn else { return }
            guard (240...4096).contains(width.integerValue), (240...4096).contains(height.integerValue) else {
                self.message("Choose a size from 240 to 4096.", error: true)
                return
            }
            self.configure {
                $0.viewport = .custom
                $0.width = width.integerValue
                $0.height = height.integerValue
                $0.rotated = false
            }
        }
    }

    @objc private func rotateViewport() { configure { $0.rotated.toggle() } }
    @objc private func zoomIn() { configure { $0.zoom = min(250, $0.zoom + 10) } }
    @objc private func zoomOut() { configure { $0.zoom = max(50, $0.zoom - 10) } }
    @objc private func resetZoom() { configure { $0.zoom = 100 } }
}
