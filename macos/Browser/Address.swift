import Foundation

enum Search: String, Codable, CaseIterable {
    case duckDuckGo = "DuckDuckGo"
    case google = "Google"
    case bing = "Bing"
    case brave = "Brave"
    case kagi = "Kagi"
    case ecosia = "Ecosia"
    case custom = "Custom"

    static func validTemplate(_ pattern: String) -> Bool {
        guard pattern.utf8.count <= 2048, (2...5).contains(pattern.components(separatedBy: "%s").count),
              let first = URL(string: pattern.replacingOccurrences(of: "%s", with: "a")),
              let second = URL(string: pattern.replacingOccurrences(of: "%s", with: "b")),
              Address.allowed(first), Address.allowed(second) else { return false }
        return first.scheme == second.scheme && first.host == second.host && first.port == second.port
    }

    func result(for words: String, custom: String?) -> URL? {
        let pattern: String
        switch self {
        case .duckDuckGo: pattern = "https://duckduckgo.com/?q=%s"
        case .google: pattern = "https://www.google.com/search?q=%s"
        case .bing: pattern = "https://www.bing.com/search?q=%s"
        case .brave: pattern = "https://search.brave.com/search?q=%s"
        case .kagi: pattern = "https://kagi.com/search?q=%s"
        case .ecosia: pattern = "https://www.ecosia.org/search?q=%s"
        case .custom:
            guard let custom, Self.validTemplate(custom) else { return nil }
            pattern = custom
        }
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-._~"))
        guard let encoded = words.addingPercentEncoding(withAllowedCharacters: allowed) else { return nil }
        return URL(string: pattern.replacingOccurrences(of: "%s", with: encoded)).flatMap { Address.allowed($0) ? $0 : nil }
    }
}

enum Address {
    static func isOtherBrowser(_ bundleID: String?) -> Bool {
        guard let id = bundleID?.lowercased(), !id.isEmpty else { return false }
        return id != "app.globe-ade.globe" && id != "app.globe-ade.globe.browser"
    }

    static func parse(_ raw: String, search: Search?, custom: String? = nil) -> URL? {
        var value = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty, value.utf8.count <= 8192, !value.contains("\\"),
              value.rangeOfCharacter(from: .controlCharacters) == nil else { return nil }

        let relative = value.hasPrefix("//")
        if relative { value.removeFirst(2) }
        let lower = value.lowercased()
        if lower.hasPrefix("https://") || lower.hasPrefix("http://") {
            return URL(string: value).flatMap { allowed($0) ? $0 : nil }
        }
        if value.contains(where: { $0.isWhitespace }) {
            // Never send a malformed URL or a pasted credential to a search provider.
            guard !value.contains(":"), !value.contains("@"), !value.contains("/") else { return nil }
            return search?.result(for: value, custom: custom)
        }
        let authority = value.prefix { !"/?#".contains($0) }
        guard !authority.isEmpty, !authority.hasSuffix(":"),
              var parts = URLComponents(string: "https://" + value),
              let url = parts.url, allowed(url), let host = parts.host?.lowercased() else { return nil }
        if host == "localhost" || host.hasSuffix(".localhost") || host == "localhost." || host.hasSuffix(".localhost.")
            || ["[::1]", "::1", "[::]", "::", "0.0.0.0"].contains(host)
            || (host.hasPrefix("127.") && host.split(separator: ".").count == 4
                && host.split(separator: ".").allSatisfy({ UInt8($0) != nil })) {
            parts.scheme = "http"
        } else if let search, !relative, parts.port == nil, !host.contains("."), !host.contains(":"),
                  authority.count == value.count {
            return search.result(for: value, custom: custom)
        }
        return parts.url
    }

    static func allowed(_ url: URL) -> Bool {
        guard url.absoluteString.utf8.count <= 8192,
              let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let scheme = parts.scheme?.lowercased(), scheme == "https" || scheme == "http",
              let host = parts.host, !host.isEmpty,
              parts.user == nil, parts.password == nil,
              host.rangeOfCharacter(from: .whitespacesAndNewlines) == nil,
              !host.contains("\\"), !host.contains("@") else { return false }
        return parts.port.map { (1...65535).contains($0) } ?? true
    }

    // A local pairing link can contain credentials in the query and fragment.
    static func shareable(_ url: URL?) -> String? {
        guard let url, allowed(url),
              var parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        parts.query = nil
        parts.fragment = nil
        return parts.string
    }
}
