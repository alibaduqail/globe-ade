import Foundation

struct ApprovedOpen: Decodable {
    let id: String
    let reuse: Bool
}

enum Request: Decodable {
    case shortcut(thread: String, command: BrowserCommand)
    case shortcuts(bindings: [BrowserBinding])
    case open(thread: String, title: String, url: String?, approval: ApprovedOpen?)
    case external(thread: String, title: String, maximize: Bool, pages: [ExternalPage])
    case notice(thread: String, message: String)
    case htmlPreview(thread: String, id: String, document: String, width: Int, appearance: Appearance)
    case htmlRender(thread: String, title: String, document: String, selection: UUID?, interactive: Bool)

    case preview(thread: String, id: String, tab: UUID?, action: Preview)

    private enum Keys: CodingKey {
        case kind, thread, title, url, urls, maximize, message, id, action, document, width, appearance
        case tabId, approval, selection, command, bindings, interactive
    }
    private enum Kind: String, Decodable {
        case open, notice, preview, external, shortcut, shortcuts
        case htmlPreview = "html_preview"
        case htmlRender = "html_render"
    }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Keys.self)
        let kind = try fields.decode(Kind.self, forKey: .kind)
        let thread = kind == .shortcuts ? "" : try fields.decode(String.self, forKey: .thread)
        guard kind == .shortcuts || (1...512).contains(thread.utf8.count) else { throw CocoaError(.fileReadCorruptFile) }
        switch kind {
        case .shortcuts:
            let bindings = try fields.decode([BrowserBinding].self, forKey: .bindings)
            guard bindings.count <= 32, bindings.allSatisfy({ !$0.equivalent.isEmpty }) else {
                throw CocoaError(.fileReadCorruptFile)
            }
            self = .shortcuts(bindings: bindings)
        case .shortcut:
            self = .shortcut(thread: thread, command: try fields.decode(BrowserCommand.self, forKey: .command))
        case .open:
            self = .open(thread: thread, title: try fields.decode(String.self, forKey: .title),
                         url: try fields.decodeIfPresent(String.self, forKey: .url),
                         approval: try fields.decodeIfPresent(ApprovedOpen.self, forKey: .approval))
        case .external:
            let urls = try fields.decode([String].self, forKey: .urls)
            guard (1...8).contains(urls.count) else { throw CocoaError(.fileReadCorruptFile) }
            var budget = 4 << 20
            self = .external(thread: thread, title: try fields.decode(String.self, forKey: .title),
                             maximize: try fields.decode(Bool.self, forKey: .maximize),
                             pages: urls.map { ExternalPage($0, remaining: &budget) })
        case .preview:
            self = .preview(thread: thread, id: try fields.decode(String.self, forKey: .id),
                            tab: try fields.decodeIfPresent(UUID.self, forKey: .tabId),
                            action: try fields.decode(Preview.self, forKey: .action))
        case .htmlPreview:
            let appearance: Appearance
            switch try fields.decodeIfPresent(String.self, forKey: .appearance) {
            case "light": appearance = .light
            case "dark": appearance = .dark
            default: appearance = .system
            }
            self = .htmlPreview(thread: thread, id: try fields.decode(String.self, forKey: .id),
                                document: try fields.decode(String.self, forKey: .document),
                                width: try fields.decodeIfPresent(Int.self, forKey: .width) ?? 728,
                                appearance: appearance)
        case .htmlRender:
            let interactive = try fields.decodeIfPresent(Bool.self, forKey: .interactive) ?? false
            let selection = try fields.decodeIfPresent(UUID.self, forKey: .selection)
            guard !interactive || selection == nil else { throw CocoaError(.fileReadCorruptFile) }
            self = .htmlRender(thread: thread, title: try fields.decode(String.self, forKey: .title),
                               document: try fields.decode(String.self, forKey: .document),
                               selection: selection, interactive: interactive)
        case .notice:
            self = .notice(thread: thread, message: try fields.decode(String.self, forKey: .message))
        }
    }

    static func read(_ receive: @escaping @MainActor (Request?) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            defer { DispatchQueue.main.async { receive(nil) } }
            let input = FileHandle.standardInput
            var line = Data()
            while true {
                var bytes = input.availableData
                if bytes.isEmpty { return }
                while !bytes.isEmpty {
                    let end = bytes.firstIndex(of: 10) ?? bytes.endIndex
                    let part = bytes[..<end]
                    // A four-MiB visual can expand to six times its size in JSON.
                    guard line.count + part.count <= 25 << 20 else { return }
                    line.append(part)
                    if end == bytes.endIndex { break }
                    guard let request = try? JSONDecoder().decode(Request.self, from: line) else { return }
                    DispatchQueue.main.sync { receive(request) }
                    line.removeAll()
                    bytes = bytes[bytes.index(after: end)...]
                }
            }
        }
    }
}

struct VisualSelection: Encodable {
    let kind = "selection"
    let thread: String
    let visual: String
    let text: String

    func frame() throws -> Data { try packet(self, body: Data()) }
}

struct WindowState: Encodable {
    let kind = "window"
    let thread: String
    let open: Bool

    func frame() throws -> Data { try packet(self, body: Data()) }
}

struct Attachment {
    let thread: String
    let text: String
    let png: Data

    private struct Header: Encodable {
        let kind = "attach"
        let thread: String
        let text: String
        let length: Int
    }

    func frame() throws -> Data {
        guard (1...512).contains(thread.utf8.count), text.utf8.count <= 16384,
              png.count <= 16 << 20, !png.isEmpty || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else { throw CocoaError(.fileWriteInvalidFileName) }
        return try packet(Header(thread: thread, text: text, length: png.count), body: png)
    }
}

enum Reply {
    case success([String: Any])
    case error(String)

    private struct Header: Encodable {
        let kind = "reply"
        let id: String
        let length: Int
        let error: String?
    }

    func frame(id: String) throws -> Data {
        switch self {
        case .success(let value):
            let body = try JSONSerialization.data(withJSONObject: value, options: [.withoutEscapingSlashes])
            let limit = value["png"] == nil ? 1 << 20 : 6 << 20
            guard body.count <= limit else { return try Reply.error("The page is too large.").frame(id: id) }
            return try packet(Header(id: id, length: body.count, error: nil), body: body)
        case .error(let error):
            return try packet(Header(id: id, length: 0, error: error), body: Data())
        }
    }
}

private func packet(_ fields: some Encodable, body: Data) throws -> Data {
    let header = try JSONEncoder().encode(fields)
    guard header.count <= 32768 else { throw CocoaError(.fileWriteOutOfSpace) }
    var length = UInt32(header.count).bigEndian
    var data = Data(bytes: &length, count: 4)
    data.append(header)
    data.append(body)
    return data
}
