import Foundation

enum VoicePipe {
    static func write(_ value: some Encodable) {
        do {
            var line = try JSONEncoder().encode(value)
            line.append(10)
            try FileHandle.standardOutput.write(contentsOf: line)
        } catch {
            exit(1)
        }
    }

    @MainActor static func run(_ source: any SpeechSource) -> Never {
        let session = VoiceSession(source) { reply in
            write(reply)
            switch reply.status {
            case .transcript, .cancelled: exit(0)
            case .error: exit(1)
            default: break
            }
        }
        listen(session.receive)
    }

    @MainActor static func listen(_ receive: @escaping @MainActor @Sendable (String?) -> Void) -> Never {
        DispatchQueue.global(qos: .userInitiated).async {
            while let line = readLine() {
                DispatchQueue.main.async { receive(line) }
            }
            DispatchQueue.main.async { receive(nil) }
        }
        dispatchMain()
    }
}
