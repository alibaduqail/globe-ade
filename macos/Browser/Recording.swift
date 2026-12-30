import AVFoundation
import CoreText
import WebKit

struct RecordingOptions: Codable {
    var fps = 10
    var clicks = false
    var shortcuts = false
}

@MainActor
final class Recording {
    private let web: WKWebView
    private let site: Site
    private let options: RecordingOptions
    private let url: URL
    private let writer: AVAssetWriter
    private let input: AVAssetWriterInput
    private let adaptor: AVAssetWriterInputPixelBufferAdaptor
    private let width: Int
    private let height: Int
    private var tick: Timer?
    private var monitor: Any?
    private var started: TimeInterval = 0
    private var count = 0
    private var capturing = false
    private var lastClick: (point: CGPoint, time: TimeInterval)?
    private var lastKey: (key: String, time: TimeInterval)?
    private var progress: ((Int, Int) -> Void)?
    private var done: ((URL?) -> Void)?
    private var cancelled = false

    init(web: WKWebView, options: RecordingOptions) throws {
        guard !web.bounds.isEmpty, let site = Site(web.url),
              [5, 10, 15].contains(options.fps) else { throw CocoaError(.fileWriteUnknown) }
        self.site = site
        self.web = web
        self.options = options
        let scale = min(1, 1280 / web.bounds.width, 960 / web.bounds.height)
        width = max(2, Int(web.bounds.width * scale) / 2 * 2)
        height = max(2, Int(web.bounds.height * scale) / 2 * 2)
        url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".mov")
        writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        let video: [String: Any] = [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: width, AVVideoHeightKey: height,
            AVVideoCompressionPropertiesKey: [
                AVVideoExpectedSourceFrameRateKey: options.fps, AVVideoAverageBitRateKey: 2_000_000,
                AVVideoMaxKeyFrameIntervalKey: options.fps * 2
            ]
        ]
        input = AVAssetWriterInput(mediaType: .video, outputSettings: video)
        input.expectsMediaDataInRealTime = true
        adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: width, kCVPixelBufferHeightKey as String: height
        ])
        guard writer.canAdd(input) else { throw CocoaError(.fileWriteUnknown) }
        writer.add(input)
    }

    func start(progress: @escaping (Int, Int) -> Void, done: @escaping (URL?) -> Void) {
        guard writer.startWriting() else { try? FileManager.default.removeItem(at: url); done(nil); return }
        writer.startSession(atSourceTime: .zero)
        self.progress = progress
        self.done = done
        started = ProcessInfo.processInfo.systemUptime
        if options.clicks || options.shortcuts {
            monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .keyDown]) { [weak self] event in
                self?.mark(event)
                return event
            }
        }
        let timer = Timer(timeInterval: 1 / Double(options.fps), repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.capture() }
        }
        tick = timer
        RunLoop.main.add(timer, forMode: .common)
        capture()
    }

    private func mark(_ event: NSEvent) {
        guard event.window === web.window else { return }
        let now = ProcessInfo.processInfo.systemUptime
        if event.type == .leftMouseDown && options.clicks {
            let point = web.convert(event.locationInWindow, from: nil)
            if web.bounds.contains(point) {
                let vertical = point.y / web.bounds.height
                lastClick = (CGPoint(x: point.x / web.bounds.width, y: web.isFlipped ? 1 - vertical : vertical), now)
            }
        } else if event.type == .keyDown && options.shortcuts,
                  let responder = web.window?.firstResponder as? NSView, responder.isDescendant(of: web) {
            // Never include typed text or values from the clipboard.
            let keys: [UInt16: String] = [36: "Return", 48: "Tab", 51: "Delete", 53: "Esc",
                                         123: "←", 124: "→", 125: "↓", 126: "↑"]
            if let name = keys[event.keyCode] { lastKey = (name, now) }
        }
    }

    private func capture() {
        let elapsed = ProcessInfo.processInfo.systemUptime - started
        guard tick != nil else { return }
        guard elapsed < 60, Site(web.url) == site, web.window?.isVisible == true,
              writer.status == .writing, count < 60 * options.fps else {
            stop()
            return
        }
        guard !capturing, input.isReadyForMoreMediaData, !web.bounds.isEmpty else { return }
        capturing = true
        let config = WKSnapshotConfiguration()
        let factor = min(CGFloat(width) / web.bounds.width, CGFloat(height) / web.bounds.height)
        config.snapshotWidth = NSNumber(value: Double(web.bounds.width * factor / (web.window?.backingScaleFactor ?? 2)))
        config.afterScreenUpdates = false
        web.takeSnapshot(with: config) { [weak self] image, _ in
            guard let self, self.tick != nil else { return }
            self.capturing = false
            guard let image = image?.cgImage(forProposedRect: nil, context: nil, hints: nil),
                  self.input.isReadyForMoreMediaData, Site(self.web.url) == self.site else { return }
            let time = self.count == 0 ? .zero : CMTime(seconds: elapsed, preferredTimescale: 600)
            guard self.append(image, at: time) else { self.stop(); return }
            self.count += 1
            self.progress?(self.count, Int(elapsed))
        }
    }

    private func append(_ image: CGImage, at time: CMTime) -> Bool {
        guard let pool = adaptor.pixelBufferPool else { return false }
        var buffer: CVPixelBuffer?
        guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer) == kCVReturnSuccess,
              let buffer, CVPixelBufferLockBaseAddress(buffer, []) == kCVReturnSuccess else { return false }
        let format = CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue
        guard let context = CGContext(data: CVPixelBufferGetBaseAddress(buffer), width: width, height: height,
                                      bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
                                      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: format) else {
            CVPixelBufferUnlockBaseAddress(buffer, [])
            return false
        }
        let bounds = CGRect(x: 0, y: 0, width: width, height: height)
        context.setFillColor(CGColor(gray: 0.1, alpha: 1))
        context.fill(bounds)
        let scale = min(bounds.width / CGFloat(image.width), bounds.height / CGFloat(image.height))
        let size = CGSize(width: CGFloat(image.width) * scale, height: CGFloat(image.height) * scale)
        let frame = CGRect(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2,
                           width: size.width, height: size.height)
        context.draw(image, in: frame)
        let now = ProcessInfo.processInfo.systemUptime
        if let click = lastClick, now - click.time < 0.45 {
            let origin = CGPoint(x: frame.minX + click.point.x * frame.width, y: frame.minY + click.point.y * frame.height)
            context.setStrokeColor(CGColor(red: 1, green: 0.54, blue: 0.1, alpha: 1))
            context.setLineWidth(3)
            context.strokeEllipse(in: CGRect(x: origin.x - 13, y: origin.y - 13, width: 26, height: 26))
        }
        if let key = lastKey, now - key.time < 0.7 {
            let label = NSAttributedString(string: key.key, attributes: [
                .font: NSFont.systemFont(ofSize: 16, weight: .medium), .foregroundColor: NSColor.white
            ])
            context.setFillColor(CGColor(gray: 0, alpha: 0.7))
            context.fill(CGRect(x: 12, y: 10, width: 86, height: 32))
            context.textPosition = CGPoint(x: 24, y: 20)
            CTLineDraw(CTLineCreateWithAttributedString(label), context)
        }
        CVPixelBufferUnlockBaseAddress(buffer, [])
        return adaptor.append(buffer, withPresentationTime: time)
    }

    func stop() {
        guard tick != nil else { return }
        tick?.invalidate()
        tick = nil
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        progress = nil
        guard !cancelled, count > 0, writer.status == .writing else {
            if writer.status == .writing { writer.cancelWriting() }
            finish(success: false)
            return
        }
        input.markAsFinished()
        let elapsed = min(60, max(1 / Double(options.fps), ProcessInfo.processInfo.systemUptime - started))
        writer.endSession(atSourceTime: CMTime(seconds: elapsed, preferredTimescale: 600))
        writer.finishWriting { [self] in
            DispatchQueue.main.async {
                self.finish(success: self.writer.status == .completed && !self.cancelled)
            }
        }
    }

    func cancel() {
        cancelled = true
        stop()
    }

    private func finish(success: Bool) {
        if !success { try? FileManager.default.removeItem(at: url) }
        let callback = done
        done = nil
        callback?(success ? url : nil)
    }
}

extension BrowserWindow {
    @objc func toggleRecording() {
        if let recording { recording.stop(); return }
        requestRecording()
    }

    func requestRecording(by request: UUID? = nil) {
        guard let window, let tab = selected, let site = Site(tab.web.url), window.attachedSheet == nil else {
            message("Open a page to record.", error: true)
            return
        }
        let options = profiles.settings.recording ?? RecordingOptions()
        let alert = NSAlert()
        alert.messageText = request == nil ? "Record this tab?" : "Allow the agent to start recording this tab?"
        alert.informativeText = "The visible page may include personal data. Recording stops after one minute or when you change tabs or sites. You choose where to save the silent video."
        let rate = NSPopUpButton(frame: NSRect(x: 0, y: 60, width: 180, height: 26))
        let rates = [5, 10, 15]
        for fps in rates { rate.addItem(withTitle: "\(fps) frames per second") }
        rate.selectItem(at: rates.firstIndex(of: options.fps) ?? 1)
        let clicks = NSButton(checkboxWithTitle: "Highlight mouse clicks", target: nil, action: nil)
        let shortcuts = NSButton(checkboxWithTitle: "Show navigation keys, Return and Tab", target: nil, action: nil)
        clicks.state = options.clicks ? .on : .off
        shortcuts.state = options.shortcuts ? .on : .off
        clicks.frame = NSRect(x: 0, y: 30, width: 330, height: 22)
        shortcuts.frame = NSRect(x: 0, y: 0, width: 330, height: 22)
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 340, height: 90))
        for child in [rate, clicks, shortcuts] { view.addSubview(child) }
        alert.accessoryView = view
        alert.addButton(withTitle: request == nil ? "Record" : "Cancel")
        alert.addButton(withTitle: request == nil ? "Cancel" : "Record")
        alert.beginSheetModal(for: window) { [weak self, weak tab] result in
            let accepted: NSApplication.ModalResponse = request == nil ? .alertFirstButtonReturn : .alertSecondButtonReturn
            guard result == accepted, let self, let tab, self.selected === tab,
                  Site(tab.web.url) == site, rates.indices.contains(rate.indexOfSelectedItem) else { return }
            if let request {
                guard let grant = self.grant, grant.id == request,
                      grant.permits(tab: tab.id, page: tab.web.url, now: ProcessInfo.processInfo.systemUptime) else { return }
            }
            let settings = RecordingOptions(fps: rates[rate.indexOfSelectedItem], clicks: clicks.state == .on,
                                            shortcuts: shortcuts.state == .on)
            self.profiles.configure { $0.recording = settings }
            self.startRecording(tab.web, options: settings, owner: request)
        }
    }

    private func startRecording(_ web: WKWebView, options: RecordingOptions, owner: UUID?) {
        guard let capture = try? Recording(web: web, options: options) else {
            message("Couldn’t start a recording.", error: true)
            return
        }
        agentRecording = owner
        recording = capture
        record.title = "● Stop 0:00"
        record.contentTintColor = .systemRed
        var last = 0
        capture.start(progress: { [weak self] _, second in
            guard second != last else { return }
            last = second
            self?.record.title = String(format: "● Stop 0:%02d", second)
        }, done: { [weak self] url in
            self?.recording = nil
            self?.agentRecording = nil
            self?.record.title = "Record…"
            self?.record.contentTintColor = nil
            guard let url else {
                self?.message("No video frames could be saved.", error: true)
                return
            }
            guard let self, let window = self.window, window.isVisible else {
                try? FileManager.default.removeItem(at: url)
                return
            }
            self.saveMovie(url, window: window)
        })
    }

    private func saveMovie(_ url: URL, window: NSWindow) {
        pendingMovie = url
        let save = NSSavePanel()
        save.allowedContentTypes = [.quickTimeMovie]
        save.nameFieldStringValue = "Globe Preview.mov"
        save.beginSheetModal(for: window) { [weak self] result in
            guard let self else { try? FileManager.default.removeItem(at: url); return }
            guard result == .OK, let destination = save.url else {
                self.discardCapture()
                return
            }
            do {
                let contents = try Data(contentsOf: url, options: [.mappedIfSafe])
                try contents.write(to: destination, options: [.atomic])
                self.discardCapture()
                self.message("Saved \(destination.lastPathComponent).")
            } catch {
                let alert = NSAlert()
                alert.messageText = "Couldn’t save your recording"
                alert.informativeText = error.localizedDescription
                alert.addButton(withTitle: "Try Again")
                alert.addButton(withTitle: "Discard").hasDestructiveAction = true
                alert.beginSheetModal(for: window) { [weak self] retry in
                    if retry == .alertFirstButtonReturn { self?.saveMovie(url, window: window) }
                    else { self?.discardCapture() }
                }
            }
        }
    }
}
