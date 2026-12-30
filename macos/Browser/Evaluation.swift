import WebKit

@MainActor
final class EvaluationReview {
    enum Phase {
        case reviewing(NSAlert), approved, declined, running
    }

    let request: BrowserEvaluation
    let grantID: UUID
    let document: UUID
    let url: URL
    let world = WKContentWorld.world(name: "Globe evaluation " + UUID().uuidString)
    let deadline = Date().addingTimeInterval(60)
    var expiration: Timer?
    var phase: Phase

    var sheet: NSWindow? {
        if case .reviewing(let alert) = phase { return alert.window }
        return nil
    }

    init(_ request: BrowserEvaluation, grant: Grant, document: UUID, url: URL, alert: NSAlert) {
        self.request = request
        grantID = grant.id
        self.document = document
        self.url = url
        phase = .reviewing(alert)
    }

    func valid(in browser: BrowserWindow, tab: Tab) -> Bool {
        browser.grant?.id == grantID && browser.permitted(tab, allowing: sheet) &&
            tab.document == document && tab.web.url == url && !tab.web.isLoading &&
            tab.error == nil && Date() < deadline
    }
}

extension BrowserWindow {
    func cancelEvaluation() {
        guard let review = evaluation else { return }
        evaluation = nil
        review.expiration?.invalidate()
        if let sheet = review.sheet { sheet.sheetParent?.endSheet(sheet, returnCode: .cancel) }
        if case .running = review.phase { pendingInteraction?(.error("Evaluation cancelled.")) }
    }

    func evaluate(_ request: BrowserEvaluation, tab: Tab, grant: Grant, respond: @escaping (Reply) -> Void) {
        if let review = evaluation {
            guard review.valid(in: self, tab: tab) else {
                cancelEvaluation()
                respond(.error("The page changed or the review expired."))
                return
            }
            if case .declined = review.phase {
                cancelEvaluation()
                if request == review.request {
                    respond(.error("JavaScript was declined."))
                    return
                }
            } else {
                guard request == review.request else {
                    respond(.error("The expression or promise setting differs from the request under review."))
                    return
                }
                if case .approved = review.phase {
                    runEvaluation(review, tab: tab, grant: grant, respond: respond)
                } else {
                    respond(.success(["awaitingUser": true]))
                }
                return
            }
        }
        guard let window, window.attachedSheet == nil, let url = tab.web.url else {
            respond(.error("Finish the pending browser action first."))
            return
        }
        let alert = Self.evaluationAlert(request, site: grant.site)
        let review = EvaluationReview(request, grant: grant, document: tab.document, url: url, alert: alert)
        evaluation = review
        review.expiration = Timer.scheduledTimer(withTimeInterval: review.deadline.timeIntervalSinceNow,
                                                  repeats: false) { [weak self, weak review] _ in
            DispatchQueue.main.async {
                guard let self, let review, self.evaluation === review else { return }
                self.cancelEvaluation()
            }
        }
        // A new document can reach WebKit before its navigation reaches the UI process.
        // Only this fresh world in the document under review gets the marker.
        tab.web.callAsyncJavaScript(Self.markDocument, arguments: ["site": grant.site.label],
                                    in: nil, in: review.world) { [weak self, weak review] result in
            guard let self, let review, self.evaluation === review else { return }
            if (try? result.get()) as? Bool != true { self.cancelEvaluation() }
        }
        alert.beginSheetModal(for: window) { [weak self, weak tab, weak review] result in
            guard let self, let review, self.evaluation === review else { return }
            guard let tab, review.valid(in: self, tab: tab) else { self.cancelEvaluation(); return }
            review.phase = result == .alertSecondButtonReturn ? .approved : .declined
        }
        respond(.success(["awaitingUser": true]))
    }

    private static func evaluationAlert(_ request: BrowserEvaluation, site: Site) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = "Allow JavaScript on \(site.label)?"
        let wait = request.awaitPromise ? "Wait for promises to finish." : "Do not wait for promises."
        alert.informativeText = """
        This code can read private data, change the page and send requests as you. The agent receives the result. \
        Allow Once lets the agent retry this exact code once within a minute. \(wait)
        """
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 440, height: 220))
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        let code = NSTextView(frame: NSRect(origin: .zero, size: scroll.contentSize))
        code.isRichText = false
        code.isEditable = false
        code.isSelectable = true
        code.isVerticallyResizable = true
        code.autoresizingMask = .width
        code.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        code.textContainer?.size = NSSize(width: scroll.contentSize.width, height: CGFloat.greatestFiniteMagnitude)
        code.textContainer?.widthTracksTextView = true
        code.textContainerInset = NSSize(width: 6, height: 6)
        code.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
        code.string = request.expression
        code.setAccessibilityLabel("JavaScript requested by the agent")
        scroll.documentView = code
        alert.accessoryView = scroll
        let cancel = alert.addButton(withTitle: "Cancel")
        let allow = alert.addButton(withTitle: "Allow Once")
        allow.hasDestructiveAction = true
        allow.keyEquivalent = ""
        cancel.keyEquivalent = "\r"
        alert.window.defaultButtonCell = cancel.cell as? NSButtonCell
        return alert
    }

    private func runEvaluation(_ review: EvaluationReview, tab: Tab, grant: Grant, respond: @escaping (Reply) -> Void) {
        review.phase = .running
        let remaining = grant.now + Grant.duration - ProcessInfo.processInfo.systemUptime
        let deadline = min(review.deadline, Date().addingTimeInterval(min(remaining, 5)))
        let complete = interruptible { [weak self, weak tab, weak review] reply in
            guard let self, let review, self.evaluation === review else {
                respond(.error("Evaluation cancelled."))
                return
            }
            self.evaluation = nil
            review.expiration?.invalidate()
            guard let tab, self.pendingDialog == nil, review.valid(in: self, tab: tab), Date() < deadline else {
                respond(.error("Evaluation timed out, the page changed or access ended."))
                return
            }
            respond(reply)
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + max(0, deadline.timeIntervalSinceNow)) {
            complete(.error("Evaluation timed out."))
        }
        // Don't queue user code behind a stalled WebKit process. Check access again when it answers.
        tab.web.callAsyncJavaScript("return globalThis.orbitReviewedDocument?.() === true;",
                                    arguments: [:], in: nil, in: review.world) { [weak self, weak review, weak tab] result in
            guard let self, let review, let tab, self.evaluation === review,
                  (try? result.get()) as? Bool == true, review.valid(in: self, tab: tab), Date() < deadline else {
                complete(.error("The page changed or agent access ended."))
                return
            }
            let arguments: [String: Any] = ["expression": review.request.expression,
                                            "wait": review.request.awaitPromise,
                                            "deadline": deadline.timeIntervalSince1970 * 1000]
            tab.web.callAsyncJavaScript(Self.evaluateScript, arguments: arguments, in: nil, in: review.world) { result in
                guard let json = (try? result.get()) as? String, json.utf8.count <= 64_000,
                      let value = try? JSONSerialization.jsonObject(with: Data(json.utf8), options: .fragmentsAllowed),
                      let wire = try? JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed, .withoutEscapingSlashes]),
                      wire.count <= 64_000 else {
                    complete(.error("JavaScript failed or did not return a supported JSON value within 64 KB."))
                    return
                }
                complete(.success(["value": value]))
            }
        }
    }

    private static let markDocument = #"""
    const origin = new URL(site).origin, page = document, href = location.href;
    if (!["localhost", "127.0.0.1", "[::1]"].includes(location.hostname) ||
        location.origin !== origin || globalThis.origin !== origin) return false;
    let active = true;
    addEventListener("pagehide", () => { active = false; }, {once: true});
    Object.defineProperty(globalThis, "orbitReviewedDocument", {
      value: () => active && document === page && location.href === href && location.origin === origin
    });
    return true;
    """#

    private static let evaluateScript = #"""
    const current = globalThis.orbitReviewedDocument;
    const now = Date.now, stringify = JSON.stringify, encode = TextEncoder.prototype.encode.bind(new TextEncoder());
    const prototype = Object.getPrototypeOf, plain = Object.prototype, array = Array.isArray;
    const finite = Number.isFinite;
    if (typeof current !== "function" || !current() || now() >= deadline) return null;
    try {
      const result = (0, eval)("(\n" + expression + "\n)");
      const value = wait ? await result : result;
      if (!current() || now() >= deadline) return null;
      let budget = 64000;
      const depth = new WeakMap();
      const json = stringify(value, function(key, item) {
        budget -= (array(this) ? 0 : key.length) + (typeof item === "string" ? item.length + 2 : 1);
        if (budget < 0) throw null;
        if (item === null || typeof item === "string" || typeof item === "boolean" || finite(item)) return item;
        if (typeof item === "object" && (array(item) || prototype(item) === plain || prototype(item) === null)) {
          const level = (depth.get(this) || 0) + 1;
          if (level > 64) throw null;
          depth.set(item, level);
          return item;
        }
        throw null;
      });
      return current() && now() < deadline && encode(json).byteLength <= 64000 ? json : null;
    } catch { return null; }
    """#
}
