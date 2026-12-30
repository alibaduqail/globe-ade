import WebKit

func checkDesktopLinks() throws {
    precondition(Address.isOtherBrowser("com.apple.Safari"))
    precondition(!Address.isOtherBrowser("app.globe-ade.globe"))
    precondition(!Address.isOtherBrowser("app.globe-ade.globe.browser"))
    precondition(!Address.isOtherBrowser(nil))
    let opened = try WindowState(thread: "fixture", open: true).frame()
    let length = opened.prefix(4).reduce(0) { ($0 << 8) | Int($1) }
    let header = try JSONSerialization.jsonObject(with: opened.dropFirst(4)) as? [String: Any]
    precondition(opened.count == length + 4 && header?["kind"] as? String == "window" &&
                 header?["thread"] as? String == "fixture" && header?["open"] as? Bool == true)
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: root) }
    let document = root.appendingPathComponent("Project Notes.HTML")
    try Data("<p>Local notes</p>".utf8).write(to: document)
    let alias = root.appendingPathComponent("alias.htm")
    try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: document)
    let oversized = root.appendingPathComponent("large.html")
    try Data(repeating: 32, count: (4 << 20) + 1).write(to: oversized)
    let desktop: [String: Any] = ["kind": "external", "thread": "fixture", "title": "Review", "maximize": true,
        "urls": ["https://example.test/ok", document.absoluteString, alias.absoluteString, oversized.absoluteString,
                 "file://remote.test/project.html", "https://alice@host/", "data:text/html,bad", "file:///etc/hosts"]]
    let result = try JSONDecoder().decode(Request.self, from: JSONSerialization.data(withJSONObject: desktop))
    guard case let .external(thread, _, maximize, pages) = result, thread == "fixture", maximize,
          pages.count == 8, case let .web(url) = pages[0], url.absoluteString == "https://example.test/ok",
          case let .document(name, contents) = pages[1], name == "Project Notes.HTML", contents == "<p>Local notes</p>" else {
        preconditionFailure("Incoming HTTP or HTML routing failed.")
    }
    for page in pages.dropFirst(2) {
        guard case .blocked = page else { preconditionFailure("An unsupported incoming link was accepted.") }
    }

    let xhtml = root.appendingPathComponent("notes.XHTML")
    try Data("<p>Works</p>".utf8).write(to: xhtml)
    var budget = 12
    guard case .document("notes.XHTML", "<p>Works</p>") = ExternalPage(xhtml.absoluteString, remaining: &budget),
          case .blocked = ExternalPage(xhtml.absoluteString, remaining: &budget) else {
        BrowserTests.fail("Only one of these two web pages fits the shared desktop batch budget.")
    }
    for value in [document.absoluteString + "?query", document.absoluteString + "#section",
                  document.absoluteString.replacingOccurrences(of: "file:///", with: "FILE:////"),
                  document.absoluteString.replacingOccurrences(of: "/Project", with: "%2fProject")] {
        var remaining = 1024
        guard case .blocked = ExternalPage(value, remaining: &remaining) else {
            BrowserTests.fail("An ambiguous local address opened as a document.")
        }
    }
    for urls in [[], Array(repeating: "https://example.test/", count: 9)] {
        var invalid = desktop
        invalid["urls"] = urls
        let data = try JSONSerialization.data(withJSONObject: invalid)
        precondition((try? JSONDecoder().decode(Request.self, from: data)) == nil)
    }
}

extension BrowserTests {
    @MainActor static func checkExternalTabs(_ browser: BrowserWindow, tab: Tab, site: Site) async {
        func open(_ page: ExternalPage) async -> Tab {
            await withCheckedContinuation { continuation in
                browser.testLoaded = { loaded in
                    browser.testLoaded = nil
                    continuation.resume(returning: loaded)
                }
                browser.openExternal([page])
            }
        }
        func read() async -> Reply {
            await withCheckedContinuation { continuation in
                browser.preview(.snapshot) { continuation.resume(returning: $0) }
            }
        }
        guard let url = tab.web.url else { fail("Missing original page.") }
        browser.allow(tab: tab, site: site)
        let before = browser.tabs.count
        let other = await open(.web(url))
        guard browser.tabs.count == before + 1, other !== tab, other.web.url == url,
              other.profile == browser.profiles.settings.profiles.first, case .error = await read() else {
            fail("A desktop URL reused a tab or inherited control of the same site.")
        }
        browser.allow(tab: other, site: site)
        let html = "<p>Offline notes</p><script>document.body.innerText = 'Changed'</script>"
        let local = await open(.document("Notes.html", html))
        let loaded = await withCheckedContinuation { continuation in
            local.web.isolated("return { text:document.body.innerText, url:location.href };") {
                continuation.resume(returning: $0)
            }
        }
        guard local.title == "Notes.html", browser.address.stringValue == "Notes.html",
              local.profile == nil, !browser.agent.isEnabled, !local.web.configuration.websiteDataStore.isPersistent,
              !local.web.configuration.defaultWebpagePreferences.allowsContentJavaScript,
              loaded?["text"] as? String == "Offline notes",
              (loaded?["url"] as? String)?.hasPrefix("globe-visual://reply/") == true, case .error = await read()
        else { fail("The local file escaped its offline view or retained agent control.") }
        browser.closeTab()
        guard browser.selected === other, case .error = await read() else {
            fail("Closing a local page restored the previous agent grant.")
        }
    }
}
