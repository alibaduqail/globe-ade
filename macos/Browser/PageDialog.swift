import WebKit

@MainActor
final class PageDialog: NSObject {
    enum Kind: String { case alert, confirm, prompt }
    let id = UUID()
    let sheet = NSAlert()
    let kind: Kind
    let grantID: UUID?
    let document: UUID
    private let input: NSTextField?
    private let hint = NSTextField(labelWithString: "")
    private let suggestion = NSTextField()
    private let use = NSButton()
    private var finish: ((String?) -> Void)?
    private var proposed = false

    init(_ kind: Kind, tab: Tab, grant: Grant?, host: String, message: String,
         defaultText: String?, finish: @escaping (String?) -> Void) {
        self.kind = kind
        grantID = grant?.id
        document = tab.document
        self.finish = finish
        input = kind == .prompt ? NSTextField(frame: NSRect(x: 0, y: 0, width: 380, height: 26)) : nil
        super.init()
        sheet.messageText = "\(host) says"
        sheet.informativeText = String(message.prefix(1200))
        let shared = grant != nil
        let height: CGFloat = kind == .prompt ? (shared ? 58 : 28) : 0
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 380, height: height + (shared ? 24 : 0)))
        if let input {
            input.stringValue = defaultText ?? ""
            input.setAccessibilityLabel("Reply to the page")
            view.addSubview(input)
            if shared {
                for (label, y) in [("Your reply", 3), ("Suggestion", 33)] {
                    let title = NSTextField(labelWithString: label)
                    title.font = .systemFont(ofSize: 12)
                    title.textColor = .secondaryLabelColor
                    title.frame = NSRect(x: 0, y: y, width: 76, height: 20)
                    view.addSubview(title)
                }
                input.frame = NSRect(x: 80, y: 0, width: 300, height: 26)
                suggestion.frame = NSRect(x: 80, y: 30, width: 220, height: 26)
                suggestion.setAccessibilityLabel("Agent suggestion")
                suggestion.placeholderString = "No agent suggestion"
                suggestion.isEditable = false
                suggestion.isSelectable = true
                view.addSubview(suggestion)
                use.frame = NSRect(x: 305, y: 29, width: 75, height: 28)
                use.title = "Use"
                use.toolTip = "Copy the suggestion into your reply for review."
                use.bezelStyle = .rounded
                use.target = self
                use.action = #selector(useSuggestion)
                use.isEnabled = false
                view.addSubview(use)
            }
        }
        if shared {
            hint.frame = NSRect(x: 0, y: height, width: 380, height: 22)
            hint.stringValue = "This tab is shared. Keep passwords and codes private."
            hint.font = .systemFont(ofSize: 12)
            view.addSubview(hint)
            sheet.addButton(withTitle: kind == .alert ? "Dismiss" : "Cancel")
            if kind != .alert { sheet.addButton(withTitle: "OK") }
            sheet.addButton(withTitle: "Take Control")
        } else {
            sheet.addButton(withTitle: "OK")
            if kind != .alert { sheet.addButton(withTitle: "Cancel") }
        }
        if !view.subviews.isEmpty { sheet.accessoryView = view }
        if let input { sheet.window.initialFirstResponder = input }
    }

    // Never send the prompt's default, the user's draft or the page's message over the pipe.
    var status: [String: Any] {
        ["type": kind.rawValue, "dialogId": id.uuidString, "proposed": proposed]
    }

    func propose(_ text: String?) -> Reply {
        guard kind != .alert, !proposed, text == nil || input != nil else {
            return .error("This dialog cannot take that suggestion.")
        }
        if let text {
            suggestion.stringValue = text
            suggestion.placeholderString = "Empty reply"
            use.isEnabled = true
        }
        proposed = true
        if text == nil { hint.stringValue = "Agent suggests OK. Keep passwords and codes private." }
        return .success(["awaitingUser": true, "dialog": status])
    }

    @objc private func useSuggestion() {
        input?.stringValue = suggestion.stringValue
        input?.selectText(nil)
    }

    func complete(accepted: Bool) {
        let done = finish
        finish = nil
        done?(accepted ? (input?.stringValue ?? "") : nil)
    }
}

extension BrowserWindow {
    func showPageDialog(_ kind: PageDialog.Kind, _ web: WKWebView, _ frame: WKFrameInfo, _ message: String,
                        defaultText: String? = nil, finish: @escaping (String?) -> Void) {
        guard let window, window.isVisible, !window.isMiniaturized,
              let tab = selected, tab.web === web, frame.isMainFrame,
              pendingDialog == nil, window.attachedSheet == nil else { finish(nil); return }
        let origin = frame.securityOrigin
        if let grant {
            let port = origin.port == 0 ? (origin.protocol == "https" ? 443 : 80) : origin.port
            guard permitted(tab), origin.protocol == grant.site.scheme, port == grant.site.port,
                  Site.urlHost(origin.host.lowercased()) == Site.urlHost(grant.site.host) else { finish(nil); return }
        }
        let dialog = PageDialog(kind, tab: tab, grant: grant, host: grant?.site.label ?? origin.host,
                                message: message, defaultText: defaultText, finish: finish)
        pendingDialog = dialog
        dialog.sheet.beginSheetModal(for: window) { [weak self, weak tab] result in
            guard let self, let tab, self.pendingDialog === dialog else {
                dialog.complete(accepted: false)
                return
            }
            self.pendingDialog = nil
            let shared = dialog.grantID != nil
            let valid = self.selected === tab && tab.document == dialog.document &&
                self.grant?.id == dialog.grantID && (!shared || self.permitted(tab, allowing: dialog.sheet.window))
            if shared && result == (kind == .alert ? .alertSecondButtonReturn : .alertThirdButtonReturn) {
                self.revoke()
            }
            let approved: NSApplication.ModalResponse = shared ? .alertSecondButtonReturn : .alertFirstButtonReturn
            dialog.complete(accepted: valid && kind != .alert && result == approved)
        }
        if grant != nil {
            pendingInteraction?(status(tab))
            waitingForLoad?.cancel()
        }
    }

    func cancelPageRequests() {
        cancelEvaluation()
        if let dialog = pendingDialog {
            pendingDialog = nil
            dialog.sheet.window.sheetParent?.endSheet(dialog.sheet.window, returnCode: .cancel)
            dialog.complete(accepted: false)
        }
        if let alert = pendingClose {
            pendingClose = nil
            alert.window.sheetParent?.endSheet(alert.window, returnCode: .cancel)
        }
    }

    func requestClose(_ tab: Tab, grant: Grant) -> Reply {
        guard let window, window.attachedSheet == nil, recording == nil, pendingMovie == nil else {
            return .error("Finish the current recording or dialog first.")
        }
        let document = tab.document
        let alert = NSAlert()
        alert.messageText = "Allow the agent to close this tab?"
        alert.informativeText = "Closing \(grant.site.label) may discard unsaved changes."
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Close Tab").hasDestructiveAction = true
        pendingClose = alert
        alert.beginSheetModal(for: window) { [weak self, weak tab] result in
            guard let self, self.pendingClose === alert else { return }
            self.pendingClose = nil
            guard result == .alertSecondButtonReturn, let tab, self.grant?.id == grant.id,
                  self.permitted(tab, allowing: alert.window), tab.document == document, self.recording == nil else { return }
            self.closeTab()
        }
        return .success(["awaitingUser": true, "closed": false])
    }
}
