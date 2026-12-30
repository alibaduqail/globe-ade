@preconcurrency import ApplicationServices
import Foundation

#if !SNAPSHOT_TESTS
@main
#endif
struct GlobeSnapshots {
    @MainActor static func main() async {
        do {
            let args = Array(CommandLine.arguments.dropFirst())
            switch args {
            case ["status"], ["status", "text"], ["request-screen"], ["request-text"]:
                let screen = args == ["request-screen"]
                    ? CGRequestScreenCaptureAccess() : CGPreflightScreenCaptureAccess()
                var accessibility: Bool?
                if args == ["request-text"] {
                    let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
                    accessibility = AXIsProcessTrustedWithOptions([key: true] as CFDictionary)
                } else if args == ["status", "text"] {
                    accessibility = AXIsProcessTrusted()
                }
                SnapshotPipe.write(SnapshotPipe.Access(screen: screen, accessibility: accessibility))
            case ["list"]:
                guard CGPreflightScreenCaptureAccess() else { throw Failure.screenPermission }
                let windows = TargetWindow.visible().lazy.filter(\.shareable).prefix(200).map(Choice.init)
                guard !windows.isEmpty else { throw Failure.noWindow }
                SnapshotPipe.write(SnapshotPipe.Windows(windows: Array(windows)))
            default:
                if args.count == 2, args[0] == "watch", let chord = Chord(rawValue: args[1]) {
                    try chord.listen()
                }
                guard args.count == 3, ["capture", "front"].contains(args[0]),
                      Data(base64Encoded: args[1])?.count == 32,
                      ["text", "image"].contains(args[2]) else { exit(64) }
                let request = Capture(key: args[1], frontOnly: args[0] == "front", includeText: args[2] == "text")
                let (header, png) = try await request.take(using: MacWindows())
                SnapshotPipe.write(header, png: png)
            }
        } catch let code as Failure {
            SnapshotPipe.write(SnapshotPipe.ErrorReply(code: code))
        } catch {
            SnapshotPipe.write(SnapshotPipe.ErrorReply(code: .unavailable))
        }
    }
}
