import ApplicationServices
import Foundation

extension TargetWindow {
    func matchingWindow<T>(_ windows: [T], identity: (T) -> (String, CGRect)?) -> T? {
        // AX provides no public window number. Never guess between two documents.
        guard !title.isEmpty else { return nil }
        let matches = windows.filter { window in
            guard let (name, bounds) = identity(window) else { return false }
            return name == title && frame.integral == bounds.integral
        }
        return matches.count == 1 ? matches.first : nil
    }
}

struct AppText {
    let window: TargetWindow
    private let deadline = ProcessInfo.processInfo.systemUptime + 0.45
    private var expired: Bool { ProcessInfo.processInfo.systemUptime >= deadline }

    private func prepare(_ element: AXUIElement) -> Bool {
        var pid: pid_t = 0
        return !expired && AXUIElementGetPid(element, &pid) == .success && pid == window.pid
            && AXUIElementSetMessagingTimeout(element, 0.06) == .success
    }

    private func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        guard !expired else { return nil }
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success
        else { return nil }
        return value
    }

    private func elements(_ node: AXUIElement, _ name: String, _ limit: Int) -> [AXUIElement]? {
        guard !expired else { return nil }
        var list: CFArray?
        guard AXUIElementCopyAttributeValues(node, name as CFString, 0, limit, &list) == .success
        else { return nil }
        return list as? [AXUIElement]
    }

    private func geometry(_ node: AXUIElement) -> CGRect? {
        var point = CGPoint.zero
        var size = CGSize.zero
        guard let location = attribute(node, kAXPositionAttribute),
              CFGetTypeID(location) == AXValueGetTypeID(),
              AXValueGetValue(location as! AXValue, .cgPoint, &point),
              let dimensions = attribute(node, kAXSizeAttribute),
              CFGetTypeID(dimensions) == AXValueGetTypeID(),
              AXValueGetValue(dimensions as! AXValue, .cgSize, &size)
        else { return nil }
        return CGRect(origin: point, size: size)
    }

    private func visibleText(_ node: AXUIElement) -> String? {
        var range = CFRange()
        guard let visible = attribute(node, kAXVisibleCharacterRangeAttribute),
              CFGetTypeID(visible) == AXValueGetTypeID(),
              AXValueGetValue(visible as! AXValue, .cfRange, &range),
              range.location >= 0, range.length > 0 else { return nil }
        range.length = min(range.length, 4096)
        var value: CFTypeRef?
        guard !expired, let parameter = AXValueCreate(.cfRange, &range),
              AXUIElementCopyParameterizedAttributeValue(
                node, kAXStringForRangeParameterizedAttribute as CFString, parameter, &value
              ) == .success else { return nil }
        return value as? String
    }

    func read() -> String? {
        guard AXIsProcessTrusted() else { return nil }
        let app = AXUIElementCreateApplication(window.pid)
        guard prepare(app), let windows = elements(app, kAXWindowsAttribute, 65),
              windows.count <= 64,
              let selected = window.matchingWindow(windows, identity: { element in
                  guard prepare(element),
                        let title = attribute(element, kAXTitleAttribute) as? String,
                        let frame = geometry(element) else { return nil }
                  return (title, frame)
              }) else { return nil }

        var pending = [selected]
        var seen = Set<String>()
        var lines: [String] = []
        var remaining = 8192
        var next = 0
        while next < pending.count && !expired && remaining > 0 {
            let node = pending[next]
            next += 1
            guard prepare(node), let role = attribute(node, kAXRoleAttribute) as? String,
                  role != kAXTextFieldRole, role != kAXComboBoxRole,
                  attribute(node, kAXSubroleAttribute) as? String != kAXSecureTextFieldSubrole
            else { continue }
            if role == kAXWindowRole && next != 1 { continue }
            let room = 160 - pending.count
            if room > 0 {
                let children = elements(node, kAXVisibleChildrenAttribute, room)
                    ?? elements(node, kAXChildrenAttribute, room) ?? []
                pending.append(contentsOf: children.prefix(room))
            }
            let text: String?
            switch role {
            case kAXStaticTextRole:
                text = attribute(node, kAXValueAttribute) as? String
            case kAXTextAreaRole:
                text = visibleText(node)
            case kAXButtonRole, kAXCheckBoxRole, kAXRadioButtonRole, kAXPopUpButtonRole, "AXLink":
                text = (attribute(node, kAXTitleAttribute) ?? attribute(node, kAXDescriptionAttribute)) as? String
            default:
                continue
            }
            guard let text, let bounds = geometry(node), bounds.intersects(window.frame) else { continue }
            let line = String(text.unicodeScalars.prefix(remaining)).trimmingCharacters(in: .whitespacesAndNewlines)
            if !line.isEmpty && seen.insert(line).inserted {
                lines.append(line)
                remaining -= line.unicodeScalars.count
            }
        }
        return expired || lines.isEmpty ? nil : lines.joined(separator: "\n")
    }
}
