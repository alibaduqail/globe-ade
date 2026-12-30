import WebKit

extension BrowserTests {
    @MainActor static func checkShortcuts() async {
        let browser = BrowserWindow(thread: "keyboard", title: "Keys", profiles: Profiles(directory: nil))
        guard let window = browser.window, let tab = browser.selected else { fail("Missing shortcut fixture.") }
        window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        window.orderBack(nil)
        defer { window.close() }
        let page = URL(string: "https://preview.test/shortcuts")!
        await withCheckedContinuation { continuation in
            browser.testLoaded = { _ in
                browser.testLoaded = nil
                continuation.resume()
            }
            tab.web.loadSimulatedRequest(URLRequest(url: page), responseHTML: "<p>Local preview</p>")
        }
        func press(_ key: String, _ flags: NSEvent.ModifierFlags) -> Bool {
            guard let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
                                               windowNumber: window.windowNumber, context: nil, characters: key,
                                               charactersIgnoringModifiers: key, isARepeat: false, keyCode: 0) else {
                fail("Could not construct a preview shortcut.")
            }
            return window.performKeyEquivalent(with: event)
        }
        func install(_ shortcuts: [(String, String)]) {
            let bindings = shortcuts.map { command, key -> [String: Any] in
                ["command": command, "key": key, "platform": true, "control": false,
                 "alt": key == "y", "shift": key == "j"]
            }
            let raw = try! JSONSerialization.data(withJSONObject: ["kind": "shortcuts", "bindings": bindings])
            guard case let .shortcuts(keys) = try? JSONDecoder().decode(Request.self, from: raw) else {
                fail("The helper refused the GPUI shortcut map.")
            }
            browser.bindings = keys
        }
        install([("zoomIn", "="), ("zoomIn", "+"), ("zoomOut", "-"), ("resetZoom", "0"),
                 ("focusUrl", "l"), ("find", "f"), ("refresh", "r"), ("toggle", "j")])
        guard press("+", [.command, .shift]), browser.profiles.settings.zoom == 110,
              press("=", .command), browser.profiles.settings.zoom == 120,
              press("-", .command), browser.profiles.settings.zoom == 110,
              press("0", .command), browser.profiles.settings.zoom == 100 else {
            fail("The focused web view did not handle the preview zoom bindings.")
        }
        browser.allow(tab: tab, site: Site(page)!)
        guard press("l", .command), browser.address.currentEditor() != nil, browser.grant == nil else {
            fail("Opening the address for editing did not return control to the user.")
        }
        browser.allow(tab: tab, site: Site(page)!)
        guard press("f", .command), !browser.findBar.isHidden, browser.grant == nil,
              let editor = browser.search.currentEditor() as? NSTextView else {
            fail("Address and find shortcuts did not transfer focus to the browser fields.")
        }
        editor.doCommand(by: #selector(NSResponder.cancelOperation(_:)))
        guard browser.findBar.isHidden else { fail("Escape left the search bar open.") }
        browser.allow(tab: tab, site: Site(page)!)
        tab.error = "Simulated load failure"
        await withCheckedContinuation { continuation in
            browser.testLoaded = { _ in
                browser.testLoaded = nil
                continuation.resume()
            }
            guard press("r", .command) else { fail("The preview did not offer a retry.") }
        }
        guard tab.web.url == page, tab.error == nil, browser.grant == nil else {
            fail("Retry did not refresh the loaded tab and revoke agent access.")
        }
        install([("find", "y"), ("toggle", "j")])
        _ = press("f", .command)
        guard let menu = browser.makeMenu().item(withTitle: "Edit")?.submenu,
              let item = menu.item(withTitle: "Find…"), item.keyEquivalent == "y",
              item.keyEquivalentModifierMask == [.option, .command],
              browser.findBar.isHidden, press("y", [.option, .command]), !browser.findBar.isHidden else {
            fail("The menu or the active tab retained a previous keyboard assignment.")
        }
        browser.closeFind()
        browser.allow(tab: tab, site: Site(page)!)
        guard press("J", [.shift, .command]), !window.isVisible, browser.grant == nil,
              browser.selected === tab, browser.tabs.count == 1 else {
            fail("Hiding the browser lost the selected tab or kept agent access.")
        }
        guard let show = browser.makeMenu().item(withTitle: "File")?.submenu?.item(withTitle: "Show Preview"),
              let action = show.action, NSApp.sendAction(action, to: show.target, from: show),
              window.isVisible, browser.selected === tab, browser.grant == nil else {
            fail("The browser menu could not bring back its hidden tab without restoring access.")
        }
        let command = #"{"kind":"shortcut","thread":"keyboard","command":"focusUrl"}"#
        guard case .shortcut("keyboard", .focusUrl) = try? JSONDecoder().decode(Request.self, from: Data(command.utf8)) else {
            fail("The helper did not decode a browser palette command.")
        }
        let agent = #"{"kind":"preview","thread":"keyboard","id":"agent","action":{"kind":"shortcut","command":"toggle"}}"#
        guard (try? JSONDecoder().decode(Request.self, from: Data(agent.utf8))) == nil else {
            fail("Agent actions must never dispatch native keyboard commands.")
        }
    }
}
