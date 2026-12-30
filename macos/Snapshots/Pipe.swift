import Foundation

enum Failure: String, Error, Encodable {
    case screenPermission, changed, noWindow, unavailable, shortcutInUse
}

enum SnapshotPipe {
    struct ErrorReply: Encodable {
        let status = "error"
        let code: Failure
    }

    struct Windows: Encodable {
        let status = "windows"
        let windows: [Choice]
    }

    struct Image: Encodable {
        let status = "image"
        let window: Choice
        let text: String?
    }

    struct Access: Encodable {
        let status = "access"
        let screen: Bool
        let accessibility: Bool?
    }

    // One JSON line, then (for a successful capture only) the PNG to EOF.
    static func write(_ message: some Encodable, png: Data? = nil) {
        do {
            var line = try JSONEncoder().encode(message)
            line.append(10)
            try FileHandle.standardOutput.write(contentsOf: line)
            if let png { try FileHandle.standardOutput.write(contentsOf: png) }
        } catch {
            exit(1)
        }
    }
}
