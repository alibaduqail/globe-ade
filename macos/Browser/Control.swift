import Foundation

struct Site: Equatable {
    let scheme: String
    let host: String
    let port: Int

    init?(_ url: URL?) {
        guard let url, Address.allowed(url), let scheme = url.scheme?.lowercased(),
              let host = url.host?.lowercased() else { return nil }
        self.scheme = scheme
        self.host = host
        port = url.port ?? (scheme == "https" ? 443 : 80)
    }

    // WebKit returns bracketed IPv6 hosts while Foundation can omit the brackets.
    static func urlHost(_ host: String) -> String {
        host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
    }

    var label: String { "\(scheme)://\(Self.urlHost(host)):\(port)" }
}

struct Grant {
    static let duration: TimeInterval = 300
    let id = UUID()
    let tab: UUID
    let site: Site
    let now: TimeInterval

    func permits(tab: UUID, page: URL?, now: TimeInterval) -> Bool {
        self.tab == tab && site == Site(page) && now >= self.now && now < self.now + Self.duration
    }
}

struct BrowserGesture: Decodable {
    enum Kind: String, Decodable { case click, type, hover, select, press, drag, scroll }
    let action: Kind
    var locator: String?
    var x: Int?
    var y: Int?
    var text: String?
    var clear: Bool?
    var key: String?
    var modifiers: [String]?
    var values: [String]?
    var source: String?
    var target: String?
    var deltaX: Int?
    var deltaY: Int?
}

struct BrowserSize: Decodable {
    enum Mode: String, Decodable { case fill, freeform, preset }
    let mode: Mode
    var preset: String?
    var orientation: String?
    var width: Int?
    var height: Int?
}

struct BrowserWait: Decodable {
    var locator: String?
    var text: String?
    var urlIncludes: String?
    var timeoutMs: Int?
}

struct BrowserEvaluation: Decodable, Equatable {
    let expression: String
    let awaitPromise: Bool

    private enum Keys: CodingKey { case expression, awaitPromise }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Keys.self)
        expression = try fields.decode(String.self, forKey: .expression)
        awaitPromise = fields.contains(.awaitPromise) ? try fields.decode(Bool.self, forKey: .awaitPromise) : true
        guard (1...64_000).contains(expression.utf8.count),
              !expression.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              expression.unicodeScalars.allSatisfy({ scalar in
                  if scalar == "\t" || scalar == "\n" || scalar == "\r" { return true }
                  switch scalar.properties.generalCategory {
                  case .control, .format, .lineSeparator, .paragraphSeparator: return false
                  default: return !scalar.properties.isDefaultIgnorableCodePoint
                  }
              }) else { throw CocoaError(.fileReadCorruptFile) }
    }

    // Swift string equality folds canonically equivalent Unicode spellings.
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.awaitPromise == rhs.awaitPromise && lhs.expression.utf8.elementsEqual(rhs.expression.utf8)
    }
}

enum Preview: Decodable {
    case status, list, snapshot, screenshot
    case back, forward, reload, recordingStart, recordingStop
    case close
    case dialog(id: UUID, accept: Bool, promptText: String?)
    case navigate(String)
    case act(BrowserGesture)
    case resize(BrowserSize)
    case setAppearance(Appearance)
    case waitFor(BrowserWait)
    case evaluate(BrowserEvaluation)

    private enum Keys: CodingKey { case kind, url, ref, text, colorScheme, dialogId, accept, promptText }
    private enum Kind: String, Decodable {
        case status, list, snapshot, screenshot, navigate, click, fill, act
        case back, forward, reload, resize, dialog, close, evaluate
        case setAppearance = "set_appearance"
        case recordingStart = "recording_start"
        case recordingStop = "recording_stop"
        case waitFor = "wait_for"
    }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Keys.self)
        switch try fields.decode(Kind.self, forKey: .kind) {
        case .status: self = .status
        case .list: self = .list
        case .snapshot: self = .snapshot
        case .screenshot: self = .screenshot
        case .back: self = .back
        case .forward: self = .forward
        case .reload: self = .reload
        case .close: self = .close
        case .dialog:
            let accept = try fields.decode(Bool.self, forKey: .accept)
            let text = try fields.decodeIfPresent(String.self, forKey: .promptText)
            if let text, !accept || text.utf8.count > 8192 { throw CocoaError(.fileReadCorruptFile) }
            self = .dialog(id: try fields.decode(UUID.self, forKey: .dialogId), accept: accept, promptText: text)
        case .recordingStart: self = .recordingStart
        case .recordingStop: self = .recordingStop
        case .navigate: self = .navigate(try fields.decode(String.self, forKey: .url))
        case .click: self = .act(BrowserGesture(action: .click, locator: try fields.decode(String.self, forKey: .ref)))
        case .fill:
            self = .act(BrowserGesture(action: .type, locator: try fields.decode(String.self, forKey: .ref),
                                       text: try fields.decode(String.self, forKey: .text), clear: true))
        case .act: self = .act(try BrowserGesture(from: decoder))
        case .resize: self = .resize(try BrowserSize(from: decoder))
        case .waitFor: self = .waitFor(try BrowserWait(from: decoder))
        case .evaluate: self = .evaluate(try BrowserEvaluation(from: decoder))
        case .setAppearance:
            switch try fields.decode(String.self, forKey: .colorScheme) {
            case "light": self = .setAppearance(.light)
            case "dark": self = .setAppearance(.dark)
            case "system": self = .setAppearance(.system)
            default: throw CocoaError(.fileReadCorruptFile)
            }
        }
    }

    var asksForState: Bool {
        switch self {
        case .list, .status: return true
        default: return false
        }
    }
}
