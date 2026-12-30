import WebKit
import AVFoundation

@main
struct BrowserTests {
    static func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data(("FAIL: " + message + "\n").utf8))
        exit(1)
    }

    @MainActor static func main() throws {
        try checkBrowserPipe()
        try checkDesktopLinks()
        checkBrowserRules()
        try checkControl()
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        try checkProfileIsolation()
        _ = Timer.scheduledTimer(withTimeInterval: 35, repeats: false) { _ in
            fail("WebKit did not finish the fixture within 35 seconds.")
        }
        Task { @MainActor in
            await checkSiteData()
            await checkWindow()
            await checkDialogs()
            await checkEvaluation()
            await checkShortcuts()
            await checkVisual()
            print("PASS: desktop links and local HTML, command framing, profile and site data isolation, tabs, WebKit selection, reviewed PNG capture, MOV recording, agent consent and revocation, fill, click, reviewed dialogs and JavaScript, tab closure, browser shortcuts and isolated visual replies")
            NSApp.terminate(nil)
        }
        app.run()
    }

    @MainActor static func checkWindow() async {
        let profiles = Profiles(directory: nil)
        let browser = BrowserWindow(thread: "fixture", title: "Tests", profiles: profiles)
        guard let window = browser.window, let tab = browser.selected else { fail("Missing window or first tab.") }
        window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        window.orderBack(nil)
        window.contentView?.layoutSubtreeIfNeeded()
        guard browser.tabs.count == 1, tab.web.bounds.width >= 400, tab.web.bounds.height >= 200 else {
            fail("WebKit does not fill the window. Bounds: \(tab.web.frame), window: \(window.frame)")
        }
        for expected in [NSWindow.Level.floating, .normal] {
            let page = browser.makeMenu().item(withTitle: "Page")?.submenu
            guard let item = page?.item(withTitle: "Keep Window on Top"), let action = item.action,
                  NSApp.sendAction(action, to: item.target, from: item), window.level == expected else {
                fail("The browser cannot toggle its floating preview.")
            }
        }
        browser.privateTab()
        guard let other = browser.selected, other.profile == nil, other !== tab,
              !other.web.configuration.websiteDataStore.isPersistent else { fail("Private tab shares a persistent profile.") }
        browser.closeTab()
        guard browser.selected === tab, browser.tabs.count == 1 else { fail("Closing a tab lost the previous selection.") }
        let fixture = #"""
        <!doctype html><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
        <title>Globe test</title>
        <style>* { margin: 0; } button { width: 160px; height: 90px; display: block; background: rgb(0,77,220); color: white; }</style>
        <button id="commit" onclick="document.querySelector('p').textContent = document.querySelector('#name').value">Apply</button>
        <p>Welcome</p><input id="name" aria-label="Name" value="private initial value">
        <input type="password" aria-label="secret field" value="private password">
        <select aria-label="Sort" onchange="document.getElementById('status').innerText = this.selectedOptions[0].label">
          <option value="asc">Ascending</option><option value="desc">Descending</option>
        </select>
        <div draggable="true" id="source">Drag source</div>
        <div role="listitem" ondragover="event.preventDefault()" ondrop="document.getElementById('status').innerText = 'Dropped'">Drop target</div>
        <div id="status">Ready</div><div style="height:1600px"></div>
        <script>
          document.querySelector("button").onmouseenter = () => document.getElementById("status").innerText = "Hovered";
          document.querySelector("input").onkeydown = event => document.getElementById("status").innerText = event.key;
        </script>
        """#
        let base = URL(string: "http://localhost:48326/example?token=secret")!
        await withCheckedContinuation { continuation in
            browser.testLoaded = { _ in
                browser.testLoaded = nil
                continuation.resume()
            }
            tab.web.loadSimulatedRequest(URLRequest(url: base), responseHTML: fixture)
        }
        guard let site = Site(tab.web.url), site == Site(base) else { fail("Fixture site failed to load.") }
        let picked = await withCheckedContinuation { continuation in
            tab.web.element(at: CGPoint(x: 12, y: 12)) { continuation.resume(returning: $0) }
        }
        guard let picked, picked.contains("#commit"), picked.contains("Apply") else {
            fail("Element picker missed the button: \(String(describing: picked))")
        }
        let outline: CGRect? = await withCheckedContinuation { continuation in
            tab.web.elementBounds(at: CGPoint(x: 12, y: 12)) { continuation.resume(returning: $0) }
        }
        guard let outline, abs(outline.width - 160) <= 2, abs(outline.height - 90) <= 2 else {
            fail("Hover outline does not match the selected button.")
        }
        browser.pickElement()
        window.contentView?.layoutSubtreeIfNeeded()
        guard let picker = browser.stage.selection, picker.frame == tab.web.frame else {
            fail("Picker is offset from the page.")
        }
        picker.cancelOperation(nil)
        guard browser.stage.selection == nil else { fail("Escape did not dismiss the picker.") }
        let image = await withCheckedContinuation { continuation in
            tab.web.capture(CGRect(x: 0, y: 0, width: 140, height: 60), maxPixels: 360) { continuation.resume(returning: $0) }
        }
        guard let image, image.starts(with: [137, 80, 78, 71]), let bitmap = NSBitmapImageRep(data: image),
              let pixel = bitmap.colorAt(x: 10, y: 10)?.usingColorSpace(.deviceRGB), pixel.blueComponent > pixel.redComponent
        else { fail("The cropped screenshot is blank, incorrectly positioned or invalid.") }
        let observer = NotificationCenter.default.addObserver(forName: NSWindow.willBeginSheetNotification,
                                                              object: window, queue: .main) { _ in
            DispatchQueue.main.async {
                guard let sheet = window.attachedSheet else { fail("Missing capture confirmation.") }
                window.endSheet(sheet, returnCode: .alertFirstButtonReturn)
            }
        }
        let attachment = await withCheckedContinuation { continuation in
            browser.emit = { continuation.resume(returning: $0) }
            browser.screenshot()
        }
        NotificationCenter.default.removeObserver(observer)
        browser.emit = nil
        guard attachment.thread == "fixture", !attachment.text.contains("secret"),
              attachment.text.contains("/example"), !attachment.png.isEmpty else {
            fail("The reviewed attachment lost its target or exposed the URL query.")
        }
        let options = RecordingOptions(fps: 10, clicks: true, shortcuts: true)
        guard let recorder = try? Recording(web: tab.web, options: options) else {
            fail("Could not initialize the video writer.")
        }
        let movie = await withCheckedContinuation { continuation in
            recorder.start(progress: { frames, _ in
                if frames >= 3 { recorder.stop() }
            }, done: { result in continuation.resume(returning: result) })
        }
        guard let movie else { fail("The recording produced no file.") }
        let asset = AVURLAsset(url: movie)
        guard let tracks = try? await asset.loadTracks(withMediaType: .video), tracks.count == 1,
              let duration = try? await asset.load(.duration), duration.seconds > 0, duration.seconds <= 60.1,
              let audio = try? await asset.loadTracks(withMediaType: .audio), audio.isEmpty else {
            fail("Expected a bounded video-only recording.")
        }
        try? FileManager.default.removeItem(at: movie)
        func call(_ action: Preview) async -> Reply {
            await withCheckedContinuation { continuation in
                browser.preview(action) { continuation.resume(returning: $0) }
            }
        }
        guard case .error = await call(.snapshot), case .error = await call(.screenshot) else {
            fail("An agent could read a tab before consent.")
        }
        browser.newTab()
        guard let hidden = browser.selected else { fail("Missing second tab.") }
        hidden.requested = URL(string: "https://hidden.example/private")
        browser.previousTab()
        browser.allow(tab: tab, site: site)
        guard case let .success(status) = await call(.status), status["granted"] as? Bool == true,
              status["url"] as? String == "http://localhost:48326/example" else {
            fail("Incorrect or sensitive status. Actual URL \(String(describing: tab.web.url)), visible \(window.isVisible).")
        }
        guard case .error = await call(.navigate("http://localhost:48327/")) else {
            fail("An agent navigated outside the granted origin.")
        }
        guard case let .success(snapshot) = await call(.snapshot), let controls = snapshot["nodes"] as? [[String: Any]],
              let field = controls.first(where: { $0["name"] as? String == "Name" })?["ref"] as? String,
              let button = controls.first(where: { $0["name"] as? String == "Apply" })?["ref"] as? String,
              !String(describing: snapshot).contains("private"), !String(describing: snapshot).contains("secret field")
        else { fail("The snapshot lost form controls or exposed sensitive values.") }
        await checkActions(browser, tab: tab, hidden: hidden, field: field, button: button, controls: controls)
        guard case .success = await call(.act(BrowserGesture(action: .type, locator: field, text: "Filled by the test", clear: true))),
              case .success = await call(.act(BrowserGesture(action: .click, locator: button))),
              case let .success(updated) = await call(.snapshot),
              String(describing: updated).contains("Filled by the test") else { fail("Fill and click did not change the page.") }
        guard case .error = await call(.act(BrowserGesture(action: .click, locator: button))) else { fail("A stale reference still works.") }
        guard case let .success(result) = await call(.screenshot), let encoded = result["png"] as? String,
              Data(base64Encoded: encoded)?.starts(with: [137, 80, 78, 71]) == true else {
            fail("The agent screenshot was not valid PNG.")
        }
        await checkHistory(browser, tab: tab)
        browser.toggleAgent()
        guard case .error = await call(.snapshot), browser.agentSettings == nil,
              browser.stage.settings.viewport == .fill else { fail("Take Control left agent state connected.") }
        browser.allow(tab: tab, site: site)
        browser.newTab()
        browser.previousTab()
        guard case .error = await call(.snapshot) else { fail("Control survived a tab change.") }
        await checkExternalTabs(browser, tab: tab, site: site)
        window.close()
    }
}
