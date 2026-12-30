import AppKit
import ImageIO
import ScreenCaptureKit
import UniformTypeIdentifiers

@MainActor protocol WindowSource {
    func current(_ key: String, frontOnly: Bool) throws -> TargetWindow
    func picture(_ window: TargetWindow) async throws -> CGImage
    func text(_ window: TargetWindow) -> String?
}

struct Capture {
    let key: String
    let frontOnly: Bool
    let includeText: Bool

    @MainActor func take(using source: some WindowSource) async throws -> (SnapshotPipe.Image, Data) {
        let window = try source.current(key, frontOnly: frontOnly)
        let image = try await source.picture(window)
        _ = try source.current(key, frontOnly: frontOnly)
        let text = includeText ? source.text(window) : nil
        if includeText { _ = try source.current(key, frontOnly: frontOnly) }
        let png = NSMutableData()
        guard let output = CGImageDestinationCreateWithData(
            png, UTType.png.identifier as CFString, 1, nil)
        else { throw Failure.unavailable }
        CGImageDestinationAddImage(output, image, nil)
        guard CGImageDestinationFinalize(output), png.length <= 31 << 20 else { throw Failure.unavailable }
        return (SnapshotPipe.Image(window: Choice(window), text: text), png as Data)
    }
}

struct MacWindows: WindowSource {
    func current(_ key: String, frontOnly: Bool) throws -> TargetWindow {
        guard CGPreflightScreenCaptureAccess() else { throw Failure.screenPermission }
        return try TargetWindow.current(key, frontOnly: frontOnly)
    }

    func picture(_ window: TargetWindow) async throws -> CGImage {
        if #available(macOS 14.0, *) {
            let content = try await SCShareableContent.excludingDesktopWindows(
                true, onScreenWindowsOnly: true)
            guard let source = content.windows.first(where: {
                $0.windowID == window.id && $0.owningApplication?.processID == window.pid
            }) else { throw Failure.changed }
            let filter = SCContentFilter(desktopIndependentWindow: source)
            let options = SCStreamConfiguration()
            let scale = min(CGFloat(filter.pointPixelScale), 2576 / max(window.frame.width, window.frame.height))
            options.width = max(1, Int((window.frame.width * scale).rounded()))
            options.height = max(1, Int((window.frame.height * scale).rounded()))
            options.showsCursor = false
            options.ignoreShadowsSingleWindow = true
            if #available(macOS 14.2, *) { options.includeChildWindows = false }
            return try await SCScreenshotManager.captureImage(
                contentFilter: filter, configuration: options)
        } else {
            guard window.frame.width * window.frame.height <= 32_000_000,
                  let legacy = CGWindowListCreateImage(
                .null, .optionIncludingWindow, window.id, [.boundsIgnoreFraming, .nominalResolution])
            else { throw Failure.unavailable }
            return legacy
        }
    }

    func text(_ window: TargetWindow) -> String? { AppText(window: window).read() }
}
