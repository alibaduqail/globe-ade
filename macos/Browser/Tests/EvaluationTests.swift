import WebKit

extension BrowserTests {
    @MainActor static func checkEvaluation() async {
        let browser = BrowserWindow(thread: "fixture", title: "Evaluation", profiles: Profiles(directory: nil))
        guard let window = browser.window, let tab = browser.selected else { fail("Missing browser tab.") }
        window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        window.orderBack(nil)
        defer { window.close() }
        let url = URL(string: "http://localhost:48326/test")!
        let site = Site(url)!
        func load(_ page: URL) async {
            await withCheckedContinuation { continuation in
                browser.testLoaded = { _ in
                    browser.testLoaded = nil
                    continuation.resume()
                }
                let html = #"""
                <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'">
                <p>Ready</p><script>globalThis.pageMarker = true</script>
                """#
                tab.web.loadSimulatedRequest(URLRequest(url: page), responseHTML: html)
            }
        }
        func action(_ expression: String, wait: Bool? = nil) -> Preview {
            var fields: [String: Any] = ["kind": "evaluate", "expression": expression]
            if let wait { fields["awaitPromise"] = wait }
            let data = try! JSONSerialization.data(withJSONObject: fields)
            return try! JSONDecoder().decode(Preview.self, from: data)
        }
        func call(_ request: Preview, _ target: UUID?) async -> Reply {
            await withCheckedContinuation { continuation in
                browser.preview(request, tabID: target) { continuation.resume(returning: $0) }
            }
        }
        func review(_ request: Preview) async -> NSWindow {
            guard case let .success(reply) = await call(request, tab.id),
                  reply["awaitingUser"] as? Bool == true, reply["value"] == nil,
                  let sheet = window.attachedSheet else { fail("Expected a fresh review sheet.") }
            return sheet
        }
        func answer(_ sheet: NSWindow, allow: Bool) async {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                window.endSheet(sheet, returnCode: allow ? .alertSecondButtonReturn : .alertFirstButtonReturn)
                DispatchQueue.main.async { continuation.resume() }
            }
        }
        func reviewed(_ expression: String, wait: Bool? = nil) async -> Reply {
            let request = action(expression, wait: wait)
            await answer(await review(request), allow: true)
            return await call(request, tab.id)
        }
        func checkText(_ expected: String) async {
            let text = await withCheckedContinuation { continuation in
                tab.web.isolated("return {text: document.querySelector('p').textContent};") {
                    continuation.resume(returning: $0?["text"] as? String)
                }
            }
            guard text == expected else { fail("The page changed without one approved retry.") }
        }
        let expression = " \n\tPromise.resolve([document.querySelector('p').textContent += 'é', " +
                         "typeof pageMarker, typeof orbitReferences, typeof orbitEndWait])\n"
        let request = action(expression)
        await load(url)
        guard case .error = await call(request, tab.id) else { fail("An unshared page was accessible.") }
        browser.allow(tab: tab, site: site)
        guard case .error = await call(request, nil), case .error = await call(request, UUID()),
              case .success = await call(.snapshot, tab.id), window.attachedSheet == nil else {
            fail("Evaluation needs the explicit active tab.")
        }
        let sheet = await review(request)
        func showsCode(_ view: NSView) -> Bool {
            if let text = view as? NSTextView, !text.isRichText, !text.isEditable,
               text.enclosingScrollView?.hasVerticalScroller == true,
               text.string.utf8.elementsEqual(expression.utf8) { return true }
            return view.subviews.contains { showsCode($0) }
        }
        guard let content = sheet.contentView, showsCode(content), sheet.defaultButtonCell?.title == "Cancel" else {
            fail("Review must show the original plain text and default to Cancel.")
        }
        guard await review(request) === sheet else { fail("An early retry replaced the review sheet.") }
        await answer(sheet, allow: false)
        guard case .error = await call(request, tab.id), window.attachedSheet == nil else {
            fail("A cancelled expression remained available.")
        }
        await checkText("Ready")
        await answer(await review(request), allow: true)
        await checkText("Ready")
        guard case .error = await call(action(expression, wait: false), tab.id),
              case .error = await call(action(expression.decomposedStringWithCanonicalMapping), tab.id),
              case .error = await call(action(expression + " "), tab.id) else {
            fail("Changed input inherited approval.")
        }
        guard case let .success(reply) = await call(action(expression, wait: true), tab.id),
              reply["value"] as? [String] == ["Readyé", "undefined", "undefined", "undefined"] else {
            fail("The exact retry did not run in its own world or await its promise.")
        }
        await answer(await review(request), allow: false)
        await checkText("Readyé")

        guard case let .success(scalar) = await reviewed("42", wait: false), scalar["value"] as? Int == 42,
              case let .success(empty) = await reviewed("null"), empty["value"] is NSNull,
              case .error = await reviewed("Promise.resolve(42)", wait: false),
              case .error = await reviewed("document.body"),
              case .error = await reviewed("({bad: undefined})"),
              case let .error(reason) = await reviewed("Promise.reject('fixture detail')"),
              !reason.contains("fixture detail"),
              case let .success(maximum) = await reviewed("'é'.repeat(31999)"),
              (maximum["value"] as? String)?.utf8.count == 63_998,
              case .error = await reviewed("'é'.repeat(32000)") else {
            fail("Evaluation lost a JSON value or leaked an unsupported, private or oversized result.")
        }

        await answer(await review(request), allow: true)
        browser.evaluation?.expiration?.fire()
        await checkText("Readyé")
        _ = await review(request)
        browser.expiration?.fire()
        await checkText("Readyé")
        guard window.attachedSheet == nil, case .error = await call(request, tab.id) else {
            fail("Grant expiry left a review open or usable.")
        }
        browser.allow(tab: tab, site: site)
        await answer(await review(request), allow: true)
        await load(url)
        await answer(await review(request), allow: true)
        browser.newTab()
        browser.previousTab()
        guard case .error = await call(request, tab.id) else { fail("Approval followed a tab switch.") }
        browser.allow(tab: tab, site: site)
        await answer(await review(request), allow: true)
        await checkText("Ready")
        let cancelled: Reply = await withCheckedContinuation { continuation in
            browser.preview(request, tabID: tab.id) { continuation.resume(returning: $0) }
            browser.revoke()
        }
        guard case .error = cancelled else { fail("A revoked review remained usable.") }
        await checkText("Ready")
        browser.allow(tab: tab, site: site)
        guard case .error = await reviewed("(history.replaceState(null, '', '#changed'), 42)") else {
            fail("A result crossed a same-document navigation.")
        }
        browser.revoke()
        for address in ["http://127.0.0.1:48326/", "http://[::1]:48326/"] {
            let page = URL(string: address)!
            await load(page)
            browser.allow(tab: tab, site: Site(page)!)
            guard case let .success(value) = await reviewed("document.querySelector('p').textContent"),
                  value["value"] as? String == "Ready" else { fail("A loopback fixture was inaccessible.") }
            browser.revoke()
        }
        let other = URL(string: "https://localhost.example.invalid/")!
        await load(other)
        browser.allow(tab: tab, site: Site(other)!)
        guard case .error = await call(request, tab.id), window.attachedSheet == nil else {
            fail("A non-loopback tab offered evaluation.")
        }
    }
}
