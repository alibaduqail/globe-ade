import WebKit

extension BrowserTests {
    @MainActor static func checkVisual() async {
        let embedded = Data(#"<svg xmlns="http://www.w3.org/2000/svg" width="11" height="11"/>"#.utf8).base64EncodedString()
        let document = #"""
        <!doctype html><style>body{margin:0} svg{display:block}</style>
        <svg width="120" height="86"><rect width="120" height="86" fill="blue"/></svg>
        <p>Saved chart</p><script>document.body.innerText = "script ran"</script>
        <img id="embedded" alt="" src="data:image/svg+xml;base64,\#(embedded)">
        <img id="blocked" alt="Unembedded chart" src="globe-visual://blocked/picture">
        <div style="height:4600px"></div>
        <iframe srcdoc="<p>Nested document</p>"></iframe>
        """#
        let visual = VisualWindow(document: document, title: "Chart", preview: true, width: 390, appearance: .dark)
        guard !visual.web.configuration.websiteDataStore.isPersistent,
              !visual.web.configuration.defaultWebpagePreferences.allowsContentJavaScript else {
            fail("The visual renderer shares a persistent or scripted profile.")
        }
        let response = await withCheckedContinuation { continuation in
            visual.begin { continuation.resume(returning: $0) }
        }
        guard case let .success(data) = response, let text = data["text"] as? String,
              text.contains("Saved chart"), !text.contains("script ran"), !text.contains("Nested document"),
              data["width"] as? Int == 390, data["capturedHeight"] as? Int == 4000,
              data["height"] as? Int == 2000, data["missingImages"] as? [String] == ["Unembedded chart"],
              let notices = data["consoleMessages"] as? [[String: String]], notices.first?["level"] == "warning",
              let contentHeight = data["contentHeight"] as? Int, contentHeight >= 4600, let encoded = data["png"] as? String,
              let image = Data(base64Encoded: encoded), let pixels = NSBitmapImageRep(data: image),
              let point = pixels.colorAt(x: 10, y: 10)?.usingColorSpace(.deviceRGB),
              point.blueComponent > point.redComponent else { fail("Missing or unsafe rendered HTML preview.") }
        let state = await withCheckedContinuation { continuation in
            visual.web.isolated("""
            return {width:innerWidth, dark:matchMedia("(prefers-color-scheme: dark)").matches,
              embedded:document.getElementById("embedded").naturalWidth, blocked:document.getElementById("blocked").naturalWidth}
            """) { continuation.resume(returning: $0) }
        }
        guard state?["width"] as? Int == 390, state?["dark"] as? Bool == true,
              state?["embedded"] as? Int == 11, state?["blocked"] as? Int == 0 else {
            fail("Wrong viewport, color theme or resource policy. \(String(describing: state))")
        }
        visual.close()

        // The saved visual's Run offline control has a separate request.
        // A preview cannot opt itself into scripts or receive a quote token.
        let spoofed = #"{"kind":"html_render","thread":"fixture","title":"Interactive","document":"<p>Hello</p>","interactive":true,"selection":"10000000-0000-4000-8000-000000000001"}"#
        guard (try? JSONDecoder().decode(Request.self, from: Data(spoofed.utf8))) == nil else {
            fail("An interactive document cannot send selections back to a chat.")
        }
        let staticPreview = VisualWindow(document: document, title: "", preview: true, interactive: true)
        guard !staticPreview.web.configuration.defaultWebpagePreferences.allowsContentJavaScript else {
            fail("A preview enabled page scripts.")
        }
        staticPreview.close()

        let interactive = VisualWindow(document: """
            <button id="counter">0</button>
            <script>
              const button = document.getElementById("counter");
              button.addEventListener("click", () => button.textContent = "1");
              button.click();
              document.body.dataset.peers = typeof RTCPeerConnection;
              try { localStorage.setItem('test', 'bad'); document.body.dataset.saved = "yes"; }
              catch { document.body.dataset.saved = "no"; }
              fetch("globe-visual://blocked/request").then(
                () => document.body.dataset.fetch = "unexpected",
                () => document.body.dataset.fetch = "blocked"
              );
            </script>
            <iframe srcdoc="<p>Nested document</p>"></iframe>
            """, title: "Test", preview: false, interactive: true)
        let load = await withCheckedContinuation { continuation in
            interactive.begin { continuation.resume(returning: $0) }
        }
        guard case .success = load else { fail("Interactive fixture did not load.") }
        let interactiveState = await withCheckedContinuation { continuation in
            interactive.web.isolated("""
              return {button: document.getElementById("counter").textContent,
                      fetch: document.body.dataset.fetch, saved: document.body.dataset.saved,
                      peers: document.body.dataset.peers, frames: window.frames.length};
              """) { continuation.resume(returning: $0) }
        }
        guard !interactive.web.configuration.websiteDataStore.isPersistent,
              interactiveState?["button"] as? String == "1",
              interactiveState?["saved"] as? String == "no",
              interactiveState?["fetch"] as? String == "blocked",
              interactiveState?["peers"] as? String == "undefined" else {
            fail("Interactive visual failed isolation checks. \(String(describing: interactiveState))")
        }
        interactive.close()
    }
}
