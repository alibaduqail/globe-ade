import CoreGraphics
import Foundation
import ImageIO

func check(_ condition: Bool, _ failure: String) {
    if !condition {
        print("FAILED: \(failure)")
        exit(1)
    }
}

@MainActor final class FixtureSource: WindowSource {
    var visible: [TargetWindow] = []
    var closes = false
    var accessible: String?
    var textReads = 0
    var changesDuringText = false

    func current(_ key: String, frontOnly: Bool) throws -> TargetWindow {
        guard let found = TargetWindow.select(key, in: visible, frontOnly: frontOnly)
        else { throw Failure.changed }
        return found
    }

    func picture(_ window: TargetWindow) async throws -> CGImage {
        if closes { visible.removeAll() }
        guard let context = CGContext(
            data: nil, width: 16, height: 8, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { throw Failure.unavailable }
        context.setFillColor(red: 0, green: 0.5, blue: 0.3, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 16, height: 8))
        guard let image = context.makeImage() else { throw Failure.unavailable }
        return image
    }

    func text(_ window: TargetWindow) -> String? {
        textReads += 1
        if changesDuringText { visible[0].title = "Private document" }
        return accessible
    }
}

@main struct Fixtures {
    @MainActor static func main() async {
        let chosen = TargetWindow(
            id: 7, pid: 42, app: "Fixture", title: "Document",
            frame: CGRect(x: 4, y: 3, width: 360, height: 200))
        let key = chosen.key
        check(TargetWindow.select(key, in: [chosen]) == chosen, "window missing")
        var replacement = chosen
        replacement.pid = 99
        check(TargetWindow.select(key, in: [replacement]) == nil, "reused window ID accepted")
        replacement = chosen
        replacement.title = "Another document"
        check(TargetWindow.select(key, in: [replacement]) == nil, "changed title accepted")
        check(TargetWindow.select(key, in: [replacement, chosen], frontOnly: true) == nil,
              "shortcut captured a window behind the new front window")
        check(TargetWindow.select(key, in: [replacement, chosen]) == chosen,
              "picker could not capture a specific non-front window")
        var protected = chosen
        protected.shareable = false
        check(TargetWindow.select(key, in: [protected]) == nil, "unshareable window accepted")
        check(TargetWindow.select(key, in: [protected, chosen], frontOnly: true) == nil,
              "shortcut skipped a protected window to capture the one behind it")
        replacement = chosen
        replacement.launched = 10
        check(TargetWindow.select(key, in: [replacement]) == nil, "restarted app accepted")
        let source = FixtureSource()
        source.visible = [chosen]
        source.closes = true
        let image = Capture(key: key, frontOnly: false, includeText: false)
        do {
            _ = try await image.take(using: source)
            check(false, "image returned after the source window closed")
        } catch Failure.changed {
        } catch {
            check(false, "unexpected capture error")
        }
        source.closes = false
        source.visible = [chosen]
        source.accessible = "Visible fixture text"
        let plain = try? await image.take(using: source)
        check(plain?.0.text == nil && plain != nil && source.textReads == 0, "unexpected app text lookup")
        guard let png = plain?.1, let decoder = CGImageSourceCreateWithData(png as CFData, nil),
              let pixels = CGImageSourceCreateImageAtIndex(decoder, 0, nil) else {
            check(false, "image payload is not decodable")
            return
        }
        check(pixels.width == 16 && pixels.height == 8, "incorrect fixture size")
        let withText = Capture(key: key, frontOnly: false, includeText: true)
        let rich = try? await withText.take(using: source)
        check(rich?.0.text == "Visible fixture text" && source.textReads == 1, "missing opted-in text")
        source.accessible = nil
        let fallback = try? await withText.take(using: source)
        check(fallback?.0.text == nil && fallback?.1 == png, "missing image fallback")
        source.changesDuringText = true
        source.accessible = "Different document"
        do {
            _ = try await withText.take(using: source)
            check(false, "returned text after the document changed")
        } catch Failure.changed {
        } catch {
            check(false, "unexpected accessibility error")
        }

        var sibling = chosen
        sibling.frame.origin.x += 50
        let identify = { (w: TargetWindow) in (w.title, w.frame) }
        check(chosen.matchingWindow([sibling, chosen], identity: identify) == chosen,
              "read text from another window with the same title")
        check(chosen.matchingWindow([chosen, chosen], identity: identify) == nil,
              "ambiguous accessibility window accepted")
        print("SnapShots fixture checks passed")
    }
}
