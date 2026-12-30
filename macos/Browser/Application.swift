import WebKit

@MainActor
final class BrowserApplication: NSObject, NSApplicationDelegate {
    private var windows: [String: BrowserWindow] = [:]
    private var bindings = [BrowserBinding]()
    private var visuals: [String: VisualWindow] = [:]
    private var preparing: VisualWindow?
    private let output = DispatchQueue(label: "app.globe-ade.browser.writes")
    private var writing = 0
    private var closing = false

    private lazy var profiles: Profiles = {
        let directory = ProcessInfo.processInfo.environment["GLOBE_BROWSER_DATA_DIR"]
            .flatMap { $0.hasPrefix("/") ? URL(fileURLWithPath: $0, isDirectory: true) : nil }
        return Profiles(directory: directory)
    }()

    func applicationDidFinishLaunching(_ notification: Notification) {
        Request.read { [weak self] request in
            guard let self, let request else { NSApp.terminate(nil); return }
            self.receive(request)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        if sender.activationPolicy() == .accessory || preparing != nil || !visuals.isEmpty || !windows.isEmpty { return false }
        closing = writing > 0
        return !closing
    }

    func applicationWillHide(_ notification: Notification) {
        for browser in windows.values { browser.revoke() }
    }

    func applicationWillTerminate(_ notification: Notification) {
        for window in windows.values {
            window.cancelPageRequests()
            window.revoke()
            window.discardCapture()
        }
    }

    private func present(_ controller: NSWindowController) {
        closing = false
        if NSApp.activationPolicy() != .regular { NSApp.setActivationPolicy(.regular) }
        controller.showWindow(nil)
        if #available(macOS 14.0, *) { NSApp.activate() }
        else { NSApp.activate(ignoringOtherApps: true) }
        controller.window?.makeKeyAndOrderFront(nil)
    }

    private func browser(thread: String, title: String, external: Bool, approval: ApprovedOpen? = nil) -> BrowserWindow? {
        if let previous = windows[thread] {
            previous.chatTitle = title
            previous.updateToolbar()
            return previous
        }
        guard windows.count < 4 else {
            let message = "Close a preview window before opening another thread."
            if let approval {
                write(thread: thread) { try Reply.error(message).frame(id: approval.id) }
            } else if let visible = windows.values.first {
                present(visible)
                visible.message(message, error: true)
            }
            return nil
        }
        let browser = BrowserWindow(thread: thread, title: title, profiles: profiles, newTab: !external)
        browser.bindings = bindings
        browser.closed = { [weak self] in
            self?.windows.removeValue(forKey: thread)
            self?.write(thread: thread, windowState: true) { try WindowState(thread: thread, open: false).frame() }
        }
        browser.emit = { [weak self] attachment in
            self?.write(thread: thread) { try attachment.frame() }
        }
        windows[thread] = browser
        write(thread: thread, windowState: true) { try WindowState(thread: thread, open: true).frame() }
        return browser
    }

    private func receive(_ request: Request) {
        switch request {
        case .shortcuts(let bindings):
            self.bindings = bindings
            for browser in windows.values { browser.bindings = bindings }
        case .shortcut(let thread, let command):
            guard let browser = windows[thread], let window = browser.window else { return }
            if command == .toggle && (!window.isVisible || window.isMiniaturized) {
                present(browser)
                return
            }
            if command != .toggle || window.attachedSheet != nil { present(browser) }
            browser.performShortcut(command)
        case .external(let thread, let title, let maximize, let pages):
            guard let browser = browser(thread: thread, title: title, external: true) else { return }
            for open in windows.values { open.revoke() }
            present(browser)
            if maximize, let window = browser.window, let screen = window.screen {
                window.setFrame(screen.visibleFrame, display: true)
            }
            browser.openExternal(pages)
        case .open(let thread, let title, let url, let approval):
            guard let browser = browser(thread: thread, title: title, external: false, approval: approval) else { return }
            present(browser)
            let opened = browser.open(url, approval: approval)
            if let approval {
                write(thread: thread) { try opened.frame(id: approval.id) }
            } else if case let .error(reason) = opened {
                browser.message(reason, error: true)
            }
        case .htmlRender(let thread, let title, let document, let selection, let interactive):
            guard (1...4 << 20).contains(document.utf8.count) else { return }
            if visuals.count >= 4 && visuals[thread] == nil, let existing = visuals.values.first {
                present(existing)
                if let window = existing.window {
                    let alert = NSAlert()
                    alert.messageText = "Close a visual before opening another thread."
                    alert.beginSheetModal(for: window)
                }
                return
            }
            for browser in windows.values { browser.revoke() }
            let visual = VisualWindow(document: document, title: title, preview: false, interactive: interactive)
            let previous = visuals.updateValue(visual, forKey: thread)
            if let selection {
                visual.onSelection { [weak self, weak visual] text in
                    guard let self, let visual, self.visuals[thread] === visual else { return }
                    let quote = VisualSelection(thread: thread, visual: selection.uuidString.lowercased(), text: text)
                    self.write(thread: thread) { try quote.frame() }
                }
            }
            visual.closed = { [weak self, weak visual] in
                if self?.visuals[thread] === visual { self?.visuals.removeValue(forKey: thread) }
            }
            present(visual)
            visual.begin()
            previous?.close()
        case .htmlPreview(let thread, let id, let document, let width, let appearance):
            closing = false
            if windows.isEmpty && visuals.isEmpty && NSApp.activationPolicy() != .accessory {
                NSApp.setActivationPolicy(.accessory)
            }
            guard preparing == nil, (240...1600).contains(width), (1...4 << 20).contains(document.utf8.count) else {
                write(thread: thread) { try Reply.error("The visual is too large or another preview is running.").frame(id: id) }
                return
            }
            let visual = VisualWindow(document: document, title: "", preview: true, width: width, appearance: appearance)
            preparing = visual
            visual.begin { [weak self] result in
                guard let self else { return }
                self.write(thread: thread) { try result.frame(id: id) }
                self.preparing?.close()
                self.preparing = nil
            }
        case .notice(let thread, let message):
            windows[thread]?.message(message)
        case .preview(let thread, let id, let tabID, let action):
            let send: (Reply) -> Void = { [weak self] reply in
                self?.write(thread: thread) { try reply.frame(id: id) }
            }
            guard let browser = windows[thread] else {
                if case .status = action { send(.success(["open": false, "granted": false])) }
                else if case .list = action { send(.success(["open": false, "granted": false, "tabs": []])) }
                else { send(.error("This thread has no open browser.")) }
                return
            }
            browser.preview(action, tabID: tabID, respond: send)
        }
    }

    private func write(thread: String, windowState: Bool = false, frame: @escaping () throws -> Data) {
        // Dropping a close while captures drain would route the next link to a closed preview.
        guard windowState || writing < 4 else {
            windows[thread]?.message("Wait for the previous captures to finish.", error: true)
            return
        }
        writing += 1
        output.async { [self] in
            let failed: Bool
            do {
                try FileHandle.standardOutput.write(contentsOf: frame())
                failed = false
            } catch {
                failed = true
            }
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.writing -= 1
                if self.closing && self.writing == 0 && self.windows.isEmpty && self.visuals.isEmpty && self.preparing == nil { NSApp.terminate(nil) }
                if failed { self.windows[thread]?.message("Couldn’t send to Globe. Try a shorter note.", error: true) }
            }
        }
    }
}

#if !BROWSER_TESTS
@main
struct BrowserMain {
    @MainActor static func main() {
        umask(0o077)
        let app = NSApplication.shared
        let controller = BrowserApplication()
        app.setActivationPolicy(.accessory)
        app.delegate = controller
        withExtendedLifetime(controller) { app.run() }
    }
}
#endif
