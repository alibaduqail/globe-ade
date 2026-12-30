import AVFoundation
import Foundation
import Speech

private enum Access: String, Encodable {
    case allowed, ask, denied, restricted

    static var microphone: Access {
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: .allowed
        case .notDetermined: .ask
        case .denied: .denied
        default: .restricted
        }
    }

    static var speech: Access {
        switch SFSpeechRecognizer.authorizationStatus() {
        case .authorized: .allowed
        case .notDetermined: .ask
        case .denied: .denied
        default: .restricted
        }
    }
}

private func availableInputs() -> [AVCaptureDevice] {
    let types: [AVCaptureDevice.DeviceType]
    if #available(macOS 14, *) {
        types = [.microphone, .external]
    } else {
        types = [.builtInMicrophone, .externalUnknown]
    }
    return AVCaptureDevice.DiscoverySession(
        deviceTypes: types, mediaType: .audio, position: .unspecified
    ).devices.filter(\.isConnected)
}

struct Catalog: Encodable {
    private struct Choice: Encodable {
        let id: String
        let name: String
    }

    private let microphone = Access.microphone
    private let speech = Access.speech
    private let microphones: [Choice]
    private let languages: [Choice]

    init() {
        microphones = microphone == .allowed ? availableInputs().map {
            Choice(id: $0.uniqueID, name: $0.localizedName)
        } : []
        languages = SFSpeechRecognizer.supportedLocales().map {
            Choice(id: $0.identifier, name: Locale.current.localizedString(forIdentifier: $0.identifier) ?? $0.identifier)
        }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}

// Capture and Speech callbacks share this helper's main queue. No audio
// buffer crosses a Swift task, a pipe or a file boundary.
@MainActor final class AppleSpeech: NSObject, SpeechSource, @preconcurrency AVCaptureAudioDataOutputSampleBufferDelegate {
    private var notify: ((Signal) -> Void)?
    private var authorization: Task<Void, Never>?
    private var capture: AVCaptureSession?
    private var output: AVCaptureAudioDataOutput?
    private var observers: [NSObjectProtocol] = []
    private var recognizer: SFSpeechRecognizer?
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var recognition: SFSpeechRecognitionTask?
    private var segment = 0
    private var words: [String] = []
    private var finishing = false

    func start(_ options: Options, notify: @escaping (Signal) -> Void) {
        self.notify = notify
        authorization = Task { [weak self] in
            guard let self else { return }
            do {
                try await authorize()
                try Task.checkCancellation()
                try begin(options)
            } catch is CancellationError {
                return
            } catch let failure as Failure {
                self.notify?(.failed(failure))
            } catch {
                self.notify?(.failed(.captureFailed))
            }
        }
    }

    private func authorize() async throws {
        if Access.microphone == .ask {
            notify?(.requestingMicrophone)
            _ = await AVCaptureDevice.requestAccess(for: .audio)
        }
        try Task.checkCancellation()
        guard Access.microphone == .allowed else { throw Failure.microphoneDenied }
        if Access.speech == .ask {
            notify?(.requestingSpeech)
            await withCheckedContinuation { continuation in
                SFSpeechRecognizer.requestAuthorization { _ in continuation.resume() }
            }
        }
        guard Access.speech == .allowed else { throw Failure.speechDenied }
    }

    private func begin(_ options: Options) throws {
        let speech: SFSpeechRecognizer?
        if let language = options.language {
            let locale = Locale(identifier: language)
            speech = SFSpeechRecognizer(locale: locale)
            guard speech?.locale.identifier == locale.identifier else { throw Failure.unsupportedLanguage }
        } else {
            speech = SFSpeechRecognizer()
        }
        guard let speech, speech.supportsOnDeviceRecognition else { throw Failure.unsupportedLanguage }
        guard speech.isAvailable else { throw Failure.unavailable }
        speech.queue = .main
        recognizer = speech

        let device: AVCaptureDevice?
        if let id = options.microphone {
            device = availableInputs().first { $0.uniqueID == id }
        } else {
            device = AVCaptureDevice.default(for: .audio)
        }
        guard let device, device.isConnected else { throw Failure.missingMicrophone }
        let input = try AVCaptureDeviceInput(device: device)
        let capture = AVCaptureSession()
        let output = AVCaptureAudioDataOutput()
        guard capture.canAddInput(input) else { throw Failure.captureFailed }
        capture.addInput(input)
        guard capture.canAddOutput(output) else { throw Failure.captureFailed }
        capture.addOutput(output)
        output.setSampleBufferDelegate(self, queue: .main)
        self.capture = capture
        self.output = output
        for name in [AVCaptureSession.runtimeErrorNotification, AVCaptureSession.wasInterruptedNotification] {
            let observer = NotificationCenter.default.addObserver(forName: name, object: capture, queue: .main) {
                [weak self] _ in
                Task { @MainActor in self?.notify?(.failed(.captureFailed)) }
            }
            observers.append(observer)
        }
        try recognize(options)
        capture.startRunning()
        guard capture.isRunning else { throw Failure.captureFailed }
        notify?(.recording(speech.locale.identifier))
    }

    private func recognize(_ options: Options) throws {
        guard let recognizer, recognizer.supportsOnDeviceRecognition else { throw Failure.unsupportedLanguage }
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = false
        request.taskHint = .dictation
        request.contextualStrings = options.dictionary
        if #available(macOS 13, *) { request.addsPunctuation = options.punctuation }
        self.request = request
        segment += 1
        let current = segment
        recognition = recognizer.recognitionTask(with: request) { @Sendable [weak self] result, error in
            guard result?.isFinal == true || error != nil else { return }
            let text = result?.isFinal == true ? result?.bestTranscription.formattedString : nil
            Task { @MainActor in
                guard let self, current == self.segment else { return }
                guard let text else {
                    self.notify?(.failed(.recognitionFailed))
                    return
                }
                self.words.append(text)
                if self.finishing {
                    let language = self.recognizer?.locale.languageCode ?? ""
                    let separator = ["zh", "ja", "th", "yue"].contains(language) ? "" : " "
                    self.notify?(.transcript(self.words.joined(separator: separator)))
                } else {
                    // Speech can end a recognition request before the user
                    // stops. Keep the next utterance in the same draft.
                    do { try self.recognize(options) }
                    catch { self.notify?(.failed(.unavailable)) }
                }
            }
        }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer,
                       from connection: AVCaptureConnection) {
        if !finishing { request?.appendAudioSampleBuffer(sampleBuffer) }
    }

    private func closeMicrophone() {
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers.removeAll()
        output?.setSampleBufferDelegate(nil, queue: nil)
        capture?.stopRunning()
        capture = nil
        output = nil
    }

    func finish() {
        finishing = true
        closeMicrophone()
        request?.endAudio()
    }

    func cancel() {
        notify = nil
        segment += 1
        authorization?.cancel()
        closeMicrophone()
        recognition?.cancel()
        recognition = nil
        request = nil
        recognizer = nil
        words.removeAll()
    }
}
