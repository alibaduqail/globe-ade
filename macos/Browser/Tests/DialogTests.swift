import WebKit

extension BrowserTests {
    @MainActor static func checkDialogs() async {
        let browser = BrowserWindow(thread: "fixture", title: "Dialogs", profiles: Profiles(directory: nil))
        guard let window = browser.window, let tab = browser.selected else { fail("Missing test tab.") }
        window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        window.orderBack(nil)
        defer { if window.isVisible { window.close() } }
        let page = URL(string: "http://[::1]:48326/dialogs")!
        let fixture = #"""
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'">
        <button onclick="document.querySelector('p').textContent = String(confirm('Continue?'))">Confirm</button>
        <button onclick="document.querySelector('p').textContent = String(prompt('Label?', 'Private default'))">Prompt</button>
        <p>Waiting</p>
        """#
        func load(_ tab: Tab, _ html: String) async {
            await withCheckedContinuation { continuation in
                browser.testLoaded = { _ in
                    browser.testLoaded = nil
                    continuation.resume()
                }
                tab.web.loadSimulatedRequest(URLRequest(url: page), responseHTML: html)
            }
        }
        func end(_ sheet: NSWindow, _ result: NSApplication.ModalResponse) async {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                window.endSheet(sheet, returnCode: result)
                DispatchQueue.main.async { continuation.resume() }
            }
        }
        func decoded(_ action: [String: Any]) -> Preview {
            let raw = try! JSONSerialization.data(withJSONObject: [
                "kind": "preview", "id": "request", "thread": "fixture", "tabId": tab.id.uuidString,
                "action": action
            ])
            guard case let .preview("fixture", "request", target, result) = try? JSONDecoder().decode(Request.self, from: raw),
                  target == tab.id else { fail("Invalid browser command envelope.") }
            return result
        }
        func call(_ action: Preview, target: UUID? = nil) async -> Reply {
            await withCheckedContinuation { continuation in
                browser.preview(action, tabID: target ?? tab.id) { continuation.resume(returning: $0) }
            }
        }
        func trigger(_ name: String) async -> UUID {
            guard case let .success(snapshot) = await call(.snapshot),
                  let nodes = snapshot["nodes"] as? [[String: Any]],
                  let ref = nodes.first(where: { $0["name"] as? String == name })?["ref"] as? String,
                  case let .success(click) = await call(.act(BrowserGesture(action: .click, locator: ref))),
                  click["awaitingUser"] as? Bool == true,
                  case let .success(state) = await call(.status),
                  let info = state["dialog"] as? [String: Any],
                  info["type"] as? String == name.lowercased(),
                  let raw = info["dialogId"] as? String, let id = UUID(uuidString: raw),
                  !String(describing: state).contains("Private default"),
                  window.attachedSheet != nil else {
                fail("A shared \(name) should pause the page and return a pending dialog to its caller.")
            }
            return id
        }
        func checkResult(_ expected: String) async {
            let result = await withCheckedContinuation { continuation in
                tab.web.isolated("return {answer:document.querySelector('p').textContent};") {
                    continuation.resume(returning: $0?["answer"] as? String)
                }
            }
            guard result == expected else { fail("Expected \(expected) on the test page, got \(String(describing: result)).") }
        }
        func button(_ view: NSView, title: String) -> NSButton? {
            if let button = view as? NSButton, button.title == title { return button }
            for child in view.subviews {
                if let match = button(child, title: title) { return match }
            }
            return nil
        }
        await load(tab, "<p>Initial page</p>")
        browser.toggleAgent()
        guard let consent = window.attachedSheet else { fail("Missing consent request.") }
        await load(tab, fixture)
        await end(consent, .alertSecondButtonReturn)
        guard browser.grant == nil else { fail("An old consent sheet granted control of a replacement page.") }
        let site = Site(page)!
        browser.toggleAgent()
        guard let allow = window.attachedSheet else { fail("The current page cannot request access.") }
        await end(allow, .alertSecondButtonReturn)
        guard browser.grant != nil else { fail("Approving access did not share the current page.") }
        var cancelled = 0
        browser.preview(.snapshot, tabID: tab.id) { if case .error = $0 { cancelled += 1 } }
        browser.revoke()
        guard cancelled == 1 else { fail("An inspection was still pending after Take Control.") }
        browser.allow(tab: tab, site: site)
        let first = await trigger("Confirm")
        let confirm = decoded(["kind": "dialog", "dialogId": first.uuidString, "accept": true])
        guard case .error = await call(confirm, target: UUID()),
              case .error = await call(.dialog(id: first, accept: true, promptText: "unexpected")),
              case .error = await call(.screenshot), case .error = await call(.close),
              case let .success(proposal) = await call(confirm), proposal["awaitingUser"] as? Bool == true,
              let sheet = window.attachedSheet else { fail("The agent bypassed the user's decision.") }
        window.endSheet(sheet, returnCode: .alertFirstButtonReturn)
        await checkResult("false")

        _ = await trigger("Confirm")
        guard let approval = window.attachedSheet else { fail("Missing user confirmation.") }
        await end(approval, .alertSecondButtonReturn)
        await checkResult("true")

        let second = await trigger("Prompt")
        let reply = #"Trial "A" <+>"#
        let prompt = decoded(["kind": "dialog", "dialogId": second.uuidString, "accept": true, "promptText": reply])
        guard first != second, case .error = await call(confirm),
              case let .success(suggestion) = await call(prompt),
              !String(describing: suggestion).contains(reply),
              case .error = await call(prompt), let sheet = window.attachedSheet, let content = sheet.contentView,
              let use = button(content, title: "Use"), use.isEnabled,
              let fields = use.superview?.subviews.compactMap({ $0 as? NSTextField }),
              fields.contains(where: { $0.isEditable && $0.stringValue == "Private default" }),
              fields.contains(where: { !$0.isEditable && $0.stringValue == reply }),
              fields.contains(where: { $0.stringValue.contains("passwords") }) else {
            fail("The proposed reply must stay distinct from the user's input and privacy warning.")
        }
        use.performClick(nil)
        window.endSheet(sheet, returnCode: .alertSecondButtonReturn)
        await checkResult(reply)

        let untouched = await trigger("Prompt")
        guard case .success = await call(.dialog(id: untouched, accept: true, promptText: "Suggested")),
              let original = window.attachedSheet else { fail("Missing prompt with original value.") }
        await end(original, .alertSecondButtonReturn)
        await checkResult("Private default")

        let third = await trigger("Prompt")
        guard case .success = await call(.dialog(id: third, accept: false, promptText: nil)),
              case .error = await call(.dialog(id: third, accept: true, promptText: "Stale")) else {
            fail("The agent could reuse a dismissed prompt.")
        }
        await checkResult("null")
        let revoked = await trigger("Confirm")
        guard let control = window.attachedSheet else { fail("Missing Take Control button.") }
        await end(control, .alertThirdButtonReturn)
        await checkResult("false")
        guard case .error = await call(.dialog(id: revoked, accept: true, promptText: nil)),
              case let .success(status) = await call(.status), status["dialog"] == nil,
              status["granted"] as? Bool == false, window.attachedSheet == nil else {
            fail("A dialog or its contents survived Take Control.")
        }
        browser.allow(tab: tab, site: site)
        let expiring = await trigger("Prompt")
        browser.expiration?.fire()
        await checkResult("null")
        guard browser.grant == nil, window.attachedSheet == nil,
              case .error = await call(.dialog(id: expiring, accept: true, promptText: "Late")) else {
            fail("Expiring access left a prompt open or reusable.")
        }
        browser.allow(tab: tab, site: site)
        let switched = await trigger("Prompt")
        browser.newTab()
        guard let other = browser.selected, other !== tab else { fail("Missing second tab.") }
        await checkResult("null")
        browser.previousTab()
        browser.allow(tab: tab, site: site)
        guard case .error = await call(.dialog(id: switched, accept: true, promptText: "Late")),
              case .error = await call(.close, target: other.id) else {
            fail("The previous grant still controlled a dialog or an inactive tab.")
        }
        func requestClose() async -> NSWindow {
            guard case let .success(result) = await call(decoded(["kind": "close"])),
                  result["awaitingUser"] as? Bool == true, result["closed"] as? Bool == false,
                  browser.tabs.count == 2, browser.selected === tab,
                  let sheet = window.attachedSheet else { fail("Closing a shared tab requires review.") }
            return sheet
        }
        await end(await requestClose(), .alertFirstButtonReturn)
        guard browser.selected === tab, browser.tabs.count == 2 else { fail("A declined close removed the page.") }
        _ = await requestClose()
        browser.toggleAgent()
        await checkResult("null")
        guard browser.selected === tab, window.attachedSheet == nil,
              case .error = await call(.close) else { fail("A revoked close request remained active.") }
        browser.allow(tab: tab, site: site)
        await end(await requestClose(), .alertSecondButtonReturn)
        guard browser.tabs.count == 1, browser.selected === other, case .error = await call(.snapshot) else {
            fail("Closing a tab retained a grant or removed the wrong tab.")
        }
        await load(other, "<p>Last tab</p>")
        browser.allow(tab: other, site: site)
        var closed = false
        browser.closed = { closed = true }
        guard case .success = await call(.close, target: other.id), let last = window.attachedSheet else {
            fail("The last tab has no close confirmation.")
        }
        await end(last, .alertSecondButtonReturn)
        guard closed, !window.isVisible, browser.tabs.isEmpty, browser.grant == nil, cancelled == 1 else {
            fail("Closing the last shared tab left its window or grant open.")
        }
    }
}
