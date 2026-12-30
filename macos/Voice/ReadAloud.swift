import AVFoundation
import Foundation

struct SystemVoice: Encodable {
    let id: String
    let name: String

    // Third-party speech providers can be installed alongside Apple's voices.
    // Restrict replies to the system voices already installed on this Mac.
    static var installed: [AVSpeechSynthesisVoice] {
        AVSpeechSynthesisVoice.speechVoices().filter { $0.identifier.hasPrefix("com.apple.") }
    }

    static var choices: [SystemVoice] {
        installed.map { voice in
            let locale = Locale.current.localizedString(forIdentifier: voice.language) ?? voice.language
            return SystemVoice(id: voice.identifier, name: "\(voice.name) · \(locale)")
        }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}

struct ReadingRequest: Decodable {
    let voice: String?
    let speed: Int
    let text: String

    func utterance() -> AVSpeechUtterance? {
        guard !text.isEmpty, text.utf8.count <= 524288, (50...200).contains(speed) else { return nil }
        let installed = SystemVoice.installed
        let chosen: AVSpeechSynthesisVoice?
        if let voice {
            chosen = installed.first { $0.identifier == voice }
        } else {
            let preferred = AVSpeechSynthesisVoice(language: nil)
            chosen = installed.first { $0.identifier == preferred?.identifier }
                ?? installed.first { $0.language == AVSpeechSynthesisVoice.currentLanguageCode() }
        }
        guard let chosen else { return nil }
        let utterance = AVSpeechUtterance(string: text)
        utterance.voice = chosen
        utterance.rate = AVSpeechUtteranceDefaultSpeechRate * Float(speed) / 100
        return utterance
    }
}

private struct ReadingEvent: Encodable {
    enum Status: String, Encodable {
        case started, paused, resumed, word, finished, unavailable, failed
    }
    let status: Status
    var start: Int?
    var end: Int?
}

@MainActor final class ReadAloud: NSObject, AVSpeechSynthesizerDelegate {
    private let synthesizer = AVSpeechSynthesizer()
    private var started = false

    func receive(_ line: String?) {
        guard let line, line != "cancel" else {
            synthesizer.stopSpeaking(at: .immediate)
            exit(0)
        }
        if synthesizer.delegate == nil {
            guard line.utf8.count <= 4194304,
                  let request = try? JSONDecoder().decode(ReadingRequest.self, from: Data(line.utf8)),
                  let utterance = request.utterance() else {
                VoicePipe.write(ReadingEvent(status: .unavailable))
                exit(1)
            }
            synthesizer.delegate = self
            synthesizer.speak(utterance)
            DispatchQueue.main.asyncAfter(deadline: .now() + 20) { [weak self] in
                if let self, !self.started { self.fail() }
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + 7200) { [weak self] in self?.fail() }
        } else if line == "pause", synthesizer.pauseSpeaking(at: .immediate) {
            VoicePipe.write(ReadingEvent(status: .paused))
        } else if line == "resume", synthesizer.continueSpeaking() {
            VoicePipe.write(ReadingEvent(status: .resumed))
        } else {
            fail()
        }
    }

    private func fail() -> Never {
        VoicePipe.write(ReadingEvent(status: .failed))
        exit(1)
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didStart utterance: AVSpeechUtterance) {
        DispatchQueue.main.async {
            self.started = true
            VoicePipe.write(ReadingEvent(status: .started))
        }
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer,
                                     willSpeakRangeOfSpeechString range: NSRange,
                                     utterance: AVSpeechUtterance) {
        // AVFoundation indexes UTF-16. Rust and the Markdown renderer use byte offsets.
        let text = utterance.speechString
        guard let indices = Range(range, in: text) else { return }
        let start = text.utf8.distance(from: text.startIndex, to: indices.lowerBound)
        let end = start + text[indices].utf8.count
        DispatchQueue.main.async {
            VoicePipe.write(ReadingEvent(status: .word, start: start, end: end))
        }
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        DispatchQueue.main.async {
            VoicePipe.write(ReadingEvent(status: .finished))
            exit(0)
        }
    }

    nonisolated func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        DispatchQueue.main.async { self.fail() }
    }
}
