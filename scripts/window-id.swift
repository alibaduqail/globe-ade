// Prints the id of the first on-screen window owned by the given process.
// Waits up to ten seconds for the window to appear.
import CoreGraphics
import Foundation

guard CommandLine.arguments.count == 2, let pid = Int(CommandLine.arguments[1]) else {
    FileHandle.standardError.write("usage: window-id.swift <pid>\n".data(using: .utf8)!)
    exit(2)
}
let deadline = Date().addingTimeInterval(10)
while Date() < deadline {
    let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    for window in windows where window[kCGWindowOwnerPID as String] as? Int == pid && window[kCGWindowLayer as String] as? Int == 0 {
        print(window[kCGWindowNumber as String] as? Int ?? 0)
        exit(0)
    }
    Thread.sleep(forTimeInterval: 0.1)
}
FileHandle.standardError.write("no window appeared for process \(pid)\n".data(using: .utf8)!)
exit(1)
