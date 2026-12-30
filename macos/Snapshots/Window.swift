import AppKit
import CryptoKit
import Foundation

struct TargetWindow: Equatable {
    var id: UInt32
    var pid: Int32
    var app: String
    var title: String
    var frame: CGRect
    var shareable = true
    var launched: TimeInterval?

    // Only this opaque reference travels in process arguments. A reused
    // window number or a new tab must invalidate an old choice.
    var key: String {
        let parts = [String(id), String(pid), launched.map { String($0) } ?? "",
                     app, title, NSStringFromRect(frame)]
        let bytes = parts.map { "\($0.utf8.count):\($0)" }.joined()
        return Data(SHA256.hash(data: Data(bytes.utf8))).base64EncodedString()
    }

    static func select(_ key: String, in windows: [Self], frontOnly: Bool = false) -> Self? {
        windows.prefix(frontOnly ? 1 : windows.count).first { $0.shareable && $0.key == key }
    }

    @MainActor static func visible() -> [Self] {
        let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
        guard let rows = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]]
        else { return [] }
        return rows.prefix(1024).compactMap { row in
            guard let id = row[kCGWindowNumber as String] as? UInt32, id != 0,
                  let pid = row[kCGWindowOwnerPID as String] as? Int32,
                  pid > 0, pid != getppid(), pid != getpid(),
                  row[kCGWindowLayer as String] as? Int == 0,
                  let alpha = row[kCGWindowAlpha as String] as? Double, alpha > 0,
                  let app = row[kCGWindowOwnerName as String] as? String, !app.isEmpty,
                  let rect = row[kCGWindowBounds as String] as? NSDictionary,
                  let frame = CGRect(dictionaryRepresentation: rect),
                  frame.width > 1, frame.height > 1,
                  frame.width <= 32_768, frame.height <= 32_768,
                  let owner = NSRunningApplication(processIdentifier: pid),
                  owner.activationPolicy == .regular else { return nil }
            let sharing = row[kCGWindowSharingState as String] as? UInt32
            return Self(id: id, pid: pid, app: app,
                        title: row[kCGWindowName as String] as? String ?? "", frame: frame,
                        shareable: sharing == 1 || sharing == 2,
                        launched: owner.launchDate?.timeIntervalSinceReferenceDate)
        }
    }

    @MainActor static func front() -> Self? {
        guard let candidate = visible().first, candidate.shareable,
              candidate.pid == NSWorkspace.shared.frontmostApplication?.processIdentifier
        else { return nil }
        return candidate
    }

    @MainActor static func current(_ key: String, frontOnly: Bool) throws -> Self {
        guard let candidate = select(key, in: visible(), frontOnly: frontOnly),
              !frontOnly || candidate.pid == NSWorkspace.shared.frontmostApplication?.processIdentifier
        else { throw Failure.changed }
        return candidate
    }
}

struct Choice: Encodable {
    let key: String
    let app: String
    let title: String
    let width: Int
    let height: Int

    init(_ window: TargetWindow) {
        func label(_ text: String) -> String {
            String(text.unicodeScalars.prefix(200))
                .components(separatedBy: .controlCharacters).joined(separator: " ")
                .trimmingCharacters(in: .whitespacesAndNewlines)
        }
        key = window.key
        app = label(window.app)
        title = label(window.title)
        width = Int(window.frame.width)
        height = Int(window.frame.height)
    }
}
