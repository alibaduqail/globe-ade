import AppKit
import Carbon.HIToolbox

enum Chord: String {
    case s, p, five

    var keyCode: UInt32 {
        switch self {
        case .s: UInt32(kVK_ANSI_S)
        case .p: UInt32(kVK_ANSI_P)
        case .five: UInt32(kVK_ANSI_5)
        }
    }

    @MainActor private static func released() {
        if NSWorkspace.shared.frontmostApplication?.processIdentifier == getppid() {
            SnapshotPipe.write(["status": "picker"])
        } else if !CGPreflightScreenCaptureAccess() {
            SnapshotPipe.write(SnapshotPipe.ErrorReply(code: .screenPermission))
        } else if let window = TargetWindow.front() {
            SnapshotPipe.write(["status": "shortcut", "key": window.key])
        } else {
            SnapshotPipe.write(SnapshotPipe.ErrorReply(code: .noWindow))
        }
    }

    @MainActor func listen() throws -> Never {
        _ = NSApplication.shared.setActivationPolicy(.prohibited)
        let target = GetApplicationEventTarget()
        // Only this application's registered chord, once at release. No event tap.
        var released = EventTypeSpec(eventClass: OSType(kEventClassKeyboard),
                                     eventKind: UInt32(kEventHotKeyReleased))
        let installed = InstallEventHandler(target, { _, _, _ in
            MainActor.assumeIsolated { Self.released() }
            return noErr
        }, 1, &released, nil, nil)
        guard installed == noErr else { throw Failure.unavailable }
        let id = EventHotKeyID(signature: 0x4F524254, id: 1)
        var registration: EventHotKeyRef?
        let modifiers = UInt32(controlKey | optionKey | cmdKey)
        guard RegisterEventHotKey(keyCode, modifiers, id, target, UInt32(kEventHotKeyExclusive),
                                  &registration) == noErr else { throw Failure.shortcutInUse }
        DispatchQueue.global(qos: .utility).async {
            // EOF is the lifetime of the parent window, even after a crash.
            _ = FileHandle.standardInput.readData(ofLength: 1)
            exit(0)
        }
        SnapshotPipe.write(["status": "registered"])
        NSApplication.shared.run()
        exit(0)
    }
}
