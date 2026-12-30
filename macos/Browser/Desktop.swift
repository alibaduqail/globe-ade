import WebKit

// Only the desktop request decoder can open a local file. It runs on the pipe
// reader, and the renderer receives just the bounded document and display name.
enum ExternalPage {
    case web(URL)
    case document(String, String)
    case blocked

    init(_ value: String, remaining: inout Int) {
        self = .blocked
        guard value.utf8.count <= 8192, !value.contains("\\"), !value.contains(where: \.isWhitespace),
              value.rangeOfCharacter(from: .controlCharacters) == nil, let url = URL(string: value) else { return }
        if Address.allowed(url) { self = .web(url); return }
        let lower = value.lowercased()
        guard lower.hasPrefix("file:///"), !lower.hasPrefix("file:////"),
              !lower.contains("%2f"), !lower.contains("%5c"), !lower.contains("%00"),
              url.isFileURL, url.host?.isEmpty != false, url.query == nil, url.fragment == nil,
              !url.hasDirectoryPath, ["html", "htm", "xhtml", "xhtm"].contains(url.pathExtension.lowercased()),
              url.path.rangeOfCharacter(from: .controlCharacters) == nil, remaining > 0 else { return }
        let fd = Darwin.open(url.path, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC)
        guard fd >= 0 else { return }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        defer { try? file.close() }
        var info = stat()
        guard fstat(fd, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG, info.st_size > 0,
              info.st_size <= remaining, let data = try? file.read(upToCount: remaining + 1),
              data.count <= remaining, let html = String(data: data, encoding: .utf8), !html.utf8.contains(0)
        else { return }
        remaining -= data.count
        self = .document(url.lastPathComponent, html)
    }
}

@MainActor
final class LocalPage {
    let name: String
    let source: VisualSource
    var started = false

    init(_ name: String, html: String) {
        self.name = String(name.filter { !$0.isNewline }.prefix(150))
        source = VisualSource(document: html)
    }
}

extension BrowserWindow {
    func openExternal(_ pages: [ExternalPage]) {
        revoke()
        guard window?.attachedSheet == nil, recording == nil else {
            message("Finish the current dialog or recording, then reopen the link.", error: true)
            return
        }
        var blocked = 0
        for page in pages {
            guard tabs.count < Self.maximumTabs else { blocked += 1; continue }
            switch page {
            case .web(let url): addTab(profile: profiles.defaultProfile, url: url)
            case .document(let name, let html): addTab(profile: nil, local: LocalPage(name, html: html))
            case .blocked: blocked += 1
            }
        }
        if tabs.isEmpty { newTab() }
        if blocked > 0 {
            message("Some links couldn’t open. Check the tab limit or choose a local UTF-8 HTML file under 4 MiB.", error: true)
        }
    }
}
