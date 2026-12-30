import WebKit

extension BrowserWindow: WKNavigationDelegate, WKUIDelegate {
    @objc func submit() {
        guard let url = Address.parse(address.stringValue, search: profiles.settings.search, custom: profiles.settings.customSearch) else {
            message("Enter a valid HTTP or HTTPS address, or search words.", error: true)
            focusAddress()
            return
        }
        revoke()
        navigate(url)
    }

    func navigate(_ url: URL) {
        guard let tab = selected, Address.allowed(url) else { return }
        if tab.local != nil { addTab(profile: profiles.defaultProfile, url: url); return }
        stage.selection = nil
        tab.error = nil
        tab.requested = url
        stage.showWelcome(false)
        window?.makeFirstResponder(tab.web)
        address.stringValue = url.absoluteString
        let request = URLRequest(url: url, timeoutInterval: 40)
        #if BROWSER_TESTS
        tab.web.loadSimulatedRequest(request, responseHTML: "<title>Test page</title>")
        #else
        tab.web.load(request)
        #endif
    }

    @objc func goBack() {
        revoke()
        selected?.web.goBack()
    }

    @objc func goForward() {
        revoke()
        selected?.web.goForward()
    }

    @objc func reload() {
        guard let tab = selected, tab.local == nil else { return }
        revoke()
        if tab.web.isLoading {
            tab.web.stopLoading()
        } else if let url = tab.requested, tab.error != nil || tab.web.url == nil {
            navigate(url)
        } else {
            tab.web.reload()
        }
    }

    @objc func showFind() {
        revoke()
        findBar.isHidden = false
        window?.makeFirstResponder(search)
        search.selectText(nil)
    }

    @objc func closeFind() {
        findBar.isHidden = true
        window?.makeFirstResponder(selected?.web)
        updateToolbar()
    }

    @objc func findNext() { find(backwards: false) }
    @objc func findPrevious() { find(backwards: true) }

    private func find(backwards: Bool) {
        guard !search.stringValue.isEmpty else { showFind(); return }
        let config = WKFindConfiguration()
        config.backwards = backwards
        config.wraps = true
        selected?.web.find(search.stringValue, configuration: config) { [weak self] result in
            if result.matchFound { self?.updateToolbar() }
            else { self?.message("No matches on this page.") }
        }
    }

    func controlTextDidBeginEditing(_ notification: Notification) {
        revoke()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy command: Selector) -> Bool {
        if command == #selector(cancelOperation(_:)) {
            if control === address {
                window?.makeFirstResponder(selected?.web)
                updateToolbar()
            } else { closeFind() }
            return true
        }
        return false
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else { decisionHandler(.cancel); return }
        let main = action.targetFrame?.isMainFrame == true
        if let local = tabs.first(where: { $0.web === webView })?.local {
            let allowed = main && !local.started && url == local.source.url
            if allowed { local.started = true }
            decisionHandler(allowed ? .allow : .cancel)
            return
        }
        if url.absoluteString == "about:blank" || (!main && ["blob", "data"].contains(url.scheme ?? "")) {
            if main && selected?.web === webView { revoke() }
            decisionHandler(.allow)
            return
        }
        guard Address.allowed(url), !action.shouldPerformDownload else {
            if main && selected?.web === webView { message("The preview blocked an unsupported link or download.", error: true) }
            decisionHandler(.cancel)
            return
        }
        if main && selected?.web === webView, let grant, grant.site != Site(url) {
            // An agent action must never carry a grant across an origin boundary.
            revoke()
            decisionHandler(.cancel)
            message("Agent control ended. Open the new site yourself to continue.")
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
                 decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void) {
        // Server redirects can change origins after the navigation action was approved.
        if response.isForMainFrame, selected?.web === webView, let grant, grant.site != Site(response.response.url) {
            revoke()
            decisionHandler(.cancel)
            message("The page redirected to a different site. Agent control ended.")
            return
        }
        guard response.canShowMIMEType else {
            decisionHandler(.cancel)
            if selected?.web === webView { message("Use your default browser to download this file.") }
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                 for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let tab = selected, tab.local == nil, tab.web === webView, grant == nil, action.navigationType == .linkActivated,
           let url = action.request.url, Address.allowed(url) {
            addTab(profile: tab.profile, url: url)
        }
        return nil
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        guard let tab = tabs.first(where: { $0.web === webView }) else { return }
        tab.document = UUID()
        tab.error = nil
        if tab === selected {
            cancelPageRequests()
            stage.selection = nil
            updateToolbar()
        }
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        guard let tab = tabs.first(where: { $0.web === webView }) else { return }
        tab.requested = webView.url
        tab.document = UUID()
        if #available(macOS 13.3, *), tab.inspectedSite != Site(webView.url) {
            tab.inspectedSite = nil
            tab.web.isInspectable = false
        }
        if tab === selected {
            cancelPageRequests()
            if let grant, grant.site != Site(webView.url) { revoke() }
            updateToolbar()
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard let tab = tabs.first(where: { $0.web === webView }) else { return }
        tab.error = nil
        tab.requested = webView.url
        if tab === selected { updateToolbar() }
        #if BROWSER_TESTS
        testLoaded?(tab)
        #endif
    }

    private func failed(_ web: WKWebView, _ error: Error) {
        let issue = error as NSError
        if issue.domain == NSURLErrorDomain && issue.code == NSURLErrorCancelled { return }
        guard let tab = tabs.first(where: { $0.web === web }) else { return }
        tab.error = "Page failed to load. \(error.localizedDescription) Choose Reload to retry."
        if tab === selected {
            cancelPageRequests()
            revoke()
            updateToolbar()
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        failed(webView, error)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        failed(webView, error)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        failed(webView, URLError(.networkConnectionLost))
    }

    func webView(_ webView: WKWebView, runJavaScriptAlertPanelWithMessage text: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void) {
        showPageDialog(.alert, webView, frame, text) { _ in completionHandler() }
    }

    func webView(_ webView: WKWebView, runJavaScriptConfirmPanelWithMessage text: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void) {
        showPageDialog(.confirm, webView, frame, text) { completionHandler($0 != nil) }
    }

    func webView(_ webView: WKWebView, runJavaScriptTextInputPanelWithPrompt text: String, defaultText: String?,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (String?) -> Void) {
        showPageDialog(.prompt, webView, frame, text, defaultText: defaultText, finish: completionHandler)
    }

    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping ([URL]?) -> Void) {
        guard let window, window.attachedSheet == nil, selected?.web === webView, selected?.local == nil, grant == nil,
              frame.isMainFrame else { completionHandler(nil); return }
        let chooser = NSOpenPanel()
        chooser.message = "Choose files to share with \(frame.securityOrigin.host)."
        chooser.allowsMultipleSelection = parameters.allowsMultipleSelection
        chooser.canChooseDirectories = parameters.allowsDirectories
        chooser.canChooseFiles = !parameters.allowsDirectories
        chooser.beginSheetModal(for: window) { completionHandler($0 == .OK ? chooser.urls : nil) }
    }

    func webView(_ webView: WKWebView, requestMediaCapturePermissionFor origin: WKSecurityOrigin,
                 initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType,
                 decisionHandler: @escaping (WKPermissionDecision) -> Void) {
        decisionHandler(.deny)
    }
}
