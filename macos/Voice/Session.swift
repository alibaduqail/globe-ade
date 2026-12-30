import Foundation

struct Options: Decodable {
    let language: String?
    let microphone: String?
    let dictionary: [String]
    let punctuation: Bool

    var valid: Bool {
        func validToken(_ value: String, limit: Int) -> Bool {
            !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
                value.utf8.count <= limit && value.rangeOfCharacter(from: .controlCharacters) == nil
        }
        return (language.map { validToken($0, limit: 128) } ?? true) &&
            (microphone.map { validToken($0, limit: 1024) } ?? true) &&
            dictionary.count <= 100 && dictionary.allSatisfy { validToken($0, limit: 64) }
    }
}

enum Failure: String, Error, Encodable {
    case microphoneDenied, speechDenied, unsupportedLanguage, unavailable
    case missingMicrophone, captureFailed, recognitionFailed, noSpeech, timeout, invalidRequest
}

struct Reply: Encodable {
    enum Status: String, Encodable {
        case requestingMicrophone, requestingSpeech, recording, stopping, transcript, cancelled, error
    }
    let status: Status
    var text: String?
    var language: String?
    var code: Failure?
}

enum Signal {
    case requestingMicrophone, requestingSpeech, recording(String), transcript(String), failed(Failure)
}

@MainActor protocol SpeechSource {
    func start(_ options: Options, notify: @escaping (Signal) -> Void)
    func finish()
    func cancel()
}

@MainActor final class VoiceSession {
    private enum Phase {
        case waiting, starting, recording(String), stopping(String), ended
    }
    private var phase = Phase.waiting
    private let source: any SpeechSource
    private let send: (Reply) -> Void

    init(_ source: any SpeechSource, send: @escaping (Reply) -> Void) {
        self.source = source
        self.send = send
    }

    func receive(_ line: String?) {
        if case .ended = phase { return }
        guard let line, line != "cancel" else {
            return end(Reply(status: .cancelled))
        }
        switch phase {
        case .waiting:
            guard line.utf8.count <= 16384,
                  let options = try? JSONDecoder().decode(Options.self, from: Data(line.utf8)),
                  options.valid else {
                return end(Reply(status: .error, code: .invalidRequest))
            }
            phase = .starting
            DispatchQueue.main.asyncAfter(deadline: .now() + 120) { [weak self] in
                if case .starting = self?.phase { self?.handle(.failed(.timeout)) }
            }
            source.start(options) { [weak self] signal in self?.handle(signal) }
        case .starting where line == "stop":
            end(Reply(status: .cancelled))
        case .recording(let locale) where line == "stop":
            phase = .stopping(locale)
            send(Reply(status: .stopping))
            DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
                if case .stopping = self?.phase { self?.handle(.failed(.timeout)) }
            }
            source.finish()
        case .stopping where line == "stop", .ended: break
        default: end(Reply(status: .error, code: .invalidRequest))
        }
    }

    private func handle(_ signal: Signal) {
        switch (phase, signal) {
        case (.ended, _): break
        case (.starting, .requestingMicrophone): send(Reply(status: .requestingMicrophone))
        case (.starting, .requestingSpeech): send(Reply(status: .requestingSpeech))
        case (.starting, .recording(let locale)):
            phase = .recording(locale)
            send(Reply(status: .recording))
            DispatchQueue.main.asyncAfter(deadline: .now() + 300) { [weak self] in
                if case .recording = self?.phase { self?.receive("stop") }
            }
        case (.stopping(let locale), .transcript(let text)):
            let words = text.trimmingCharacters(in: .whitespacesAndNewlines)
            end(words.isEmpty
                ? Reply(status: .error, code: .noSpeech)
                : Reply(status: .transcript, text: words, language: locale))
        case (_, .failed(let reason)):
            end(Reply(status: .error, code: reason))
        default: break
        }
    }

    private func end(_ reply: Reply) {
        phase = .ended
        source.cancel()
        send(reply)
    }
}
