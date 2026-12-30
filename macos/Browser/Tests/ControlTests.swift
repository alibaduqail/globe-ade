import WebKit

func checkControl() throws {
    let tab = UUID()
    let page = URL(string: "http://localhost:3000/home")!
    let grant = Grant(tab: tab, site: Site(page)!, now: 100)
    precondition(grant.permits(tab: tab, page: URL(string: "http://localhost:3000/settings"), now: 101))
    precondition(!grant.permits(tab: UUID(), page: page, now: 101))
    precondition(!grant.permits(tab: tab, page: page, now: 401))
    precondition(!grant.permits(tab: tab, page: URL(string: "http://localhost:8080"), now: 101))
    precondition(!grant.permits(tab: tab, page: URL(string: "https://localhost:3000"), now: 101))
    precondition(!grant.permits(tab: tab, page: URL(string: "file:///etc/hosts"), now: 101))
    precondition(Site(URL(string: "https://example.org:443/")!) == Site(URL(string: "https://example.org")!))
    let input = #"{"kind":"preview","id":"42","thread":"abc","action":{"kind":"fill","ref":"x1","text":"query"}}"#
    guard case let .preview(_, _, nil, .act(event)) = try JSONDecoder().decode(Request.self, from: Data(input.utf8)) else {
        preconditionFailure("The helper did not decode a fill action.")
    }
    precondition(event.action == .type && event.locator == "x1" && event.text == "query" && event.clear == true)
    for gesture in [
        #"{"kind":"act","action":"type","text":"Draft","clear":false,"locator":"aria-ref=A-3"}"#,
        #"{"kind":"act","action":"scroll","deltaY":340}"#,
        #"{"kind":"act","action":"press","key":"Tab","modifiers":["Shift"]}"#,
        #"{"kind":"wait_for","text":"Done","timeoutMs":500}"#,
        #"{"kind":"recording_start"}"#, #"{"kind":"recording_stop"}"#,
        #"{"kind":"set_appearance","colorScheme":"dark"}"#,
        #"{"kind":"resize","mode":"freeform","width":390,"height":844}"#,
        #"{"kind":"back"}"#, #"{"kind":"forward"}"#, #"{"kind":"reload"}"#, #"{"kind":"list"}"#
    ] {
        let raw = #"{"kind":"preview","id":"42","thread":"abc","tabId":"\#(tab.uuidString)","action":\#(gesture)}"#
        guard (try? JSONDecoder().decode(Request.self, from: Data(raw.utf8))) != nil else {
            BrowserTests.fail("Missing browser action " + gesture)
        }
    }
    let bad = input.replacingOccurrences(of: "fill", with: "execute")
    precondition((try? JSONDecoder().decode(Request.self, from: Data(bad.utf8))) == nil)

    func evaluation(_ expression: String, wait: Any = true) -> Request? {
        let action: [String: Any] = ["kind": "evaluate", "expression": expression, "awaitPromise": wait]
        let raw = try! JSONSerialization.data(withJSONObject: [
            "kind": "preview", "id": "42", "thread": "abc", "tabId": tab.uuidString, "action": action
        ])
        return try? JSONDecoder().decode(Request.self, from: raw)
    }
    let limit = String(repeating: "é", count: 32_000)
    precondition(evaluation(limit) != nil && evaluation(limit + " ") == nil)
    precondition(evaluation(" \t1\r\n", wait: false) != nil)
    precondition(evaluation("1", wait: NSNull()) == nil && evaluation("1", wait: 1) == nil)
    for invalid in ["", " \n\t", "a\u{00}b", "a\u{1b}b", "a\u{200b}b", "a\u{202e}b", "a\u{2066}b"] {
        precondition(evaluation(invalid) == nil)
    }
}

import WebKit

extension BrowserTests {
    @MainActor static func checkActions(_ browser: BrowserWindow, tab: Tab, hidden: Tab,
                                         field: String, button: String, controls: [[String: Any]]) async {
        func run(_ action: Preview, _ target: UUID? = nil) async -> Reply {
            await withCheckedContinuation { continuation in
                browser.preview(action, tabID: target ?? tab.id) { continuation.resume(returning: $0) }
            }
        }
        func act(_ input: BrowserGesture) async {
            if case let .error(error) = await run(.act(input)) { fail("Gesture \(input.action) failed: \(error)") }
        }
        func contains(_ text: String) async {
            if case let .error(error) = await run(.waitFor(BrowserWait(text: text, timeoutMs: 650))) {
                fail("Missing text \(text): \(error)")
            }
        }
        guard case let .success(state) = await run(.list),
              let tabs = state["tabs"] as? [[String: Any]], tabs.count == 2,
              !String(describing: tabs).contains("hidden.example"),
              case .error = await run(.screenshot, hidden.id), case .error = await run(.back),
              case .error = await run(.forward) else { fail("Tab or history access escaped the grant.") }
        let locator = "aria-ref=" + field
        await act(BrowserGesture(action: .type, locator: locator, text: "Draft", clear: true))
        await act(BrowserGesture(action: .type, locator: locator, text: " 24"))
        await act(BrowserGesture(action: .press, key: "Backspace"))
        await contains("Backspace")
        await act(BrowserGesture(action: .click, x: 12, y: 12))
        await contains("Draft 2")
        await act(BrowserGesture(action: .hover, locator: "aria-ref=" + button))
        await contains("Hovered")
        func ref(_ name: String) -> String {
            guard let id = controls.first(where: { $0["name"] as? String == name })?["locator"] as? String else {
                fail("Missing locator for " + name)
            }
            return id
        }
        await act(BrowserGesture(action: .select, locator: ref("Sort"), values: ["Descending"]))
        await contains("Descending")
        await act(BrowserGesture(action: .drag, source: ref("Drag source"), target: ref("Drop target")))
        await contains("Dropped")
        let waited: Reply = await withCheckedContinuation { continuation in
            browser.preview(.waitFor(BrowserWait(text: "Updated", urlIncludes: "/example", timeoutMs: 1200))) {
                continuation.resume(returning: $0)
            }
            tab.web.isolated("document.getElementById('status').innerText = 'Updated'; return {};") { _ in }
        }
        guard case .success = waited else { fail("DOM mutation failed to wake a wait.") }
        await act(BrowserGesture(action: .scroll, deltaY: 240))
        let scroll = await withCheckedContinuation { continuation in
            tab.web.isolated("return {offset:scrollY};") { continuation.resume(returning: $0) }
        }
        guard let offset = scroll?["offset"] as? Double, offset > 0 else { fail("Scroll action did not move the viewport.") }
        await act(BrowserGesture(action: .scroll, deltaY: -240))
        guard case .success = await run(.setAppearance(.dark)),
              case let .success(resized) = await run(.resize(BrowserSize(mode: .preset, preset: "phone"))),
              let viewport = resized["viewport"] as? [String: Int],
              abs((viewport["width"] ?? 0) - 390) <= 2, abs((viewport["height"] ?? 0) - 844) <= 2,
              resized["colorScheme"] as? String == "dark", browser.profiles.settings.appearance == .system,
              browser.profiles.settings.viewport == .fill else { fail("Temporary viewport altered the user profile.") }
        guard case .error = await run(.recordingStop),
              case let .success(request) = await run(.recordingStart), request["awaitingUser"] as? Bool == true,
              browser.recording == nil, let window = browser.window, let prompt = window.attachedSheet else {
            fail("An agent recording bypassed the separate confirmation.")
        }
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            window.endSheet(prompt, returnCode: .alertFirstButtonReturn)
            DispatchQueue.main.async { continuation.resume() }
        }
        guard browser.recording == nil else { fail("Recording started despite cancellation.") }
    }

    @MainActor static func checkHistory(_ browser: BrowserWindow, tab: Tab) async {
        let created = await withCheckedContinuation { continuation in
            tab.web.isolated("history.pushState({}, '', '/local-step'); return {ok:true};") {
                continuation.resume(returning: $0)
            }
        }
        guard created?["ok"] as? Bool == true else { fail("Failed to set up same-document history.") }
        func request(_ action: Preview) async -> Reply {
            await withCheckedContinuation { continuation in
                browser.preview(action) { continuation.resume(returning: $0) }
            }
        }
        for (move, path) in [(Preview.back, "/example"), (.forward, "/local-step")] {
            if case let .error(error) = await request(move) {
                fail("Cannot move to \(path): \(error), back=\(String(describing: tab.web.backForwardList.backItem?.url)), now=\(String(describing: tab.web.url))")
            }
            if case let .error(error) = await request(.waitFor(BrowserWait(urlIncludes: path, timeoutMs: 1000))) {
                fail("At \(String(describing: tab.web.url)), waiting for \(path): \(error)")
            }
        }
    }
}
