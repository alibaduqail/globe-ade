import AppKit

enum BrowserCommand: String, Decodable {
    case toggle, refresh, focusUrl, zoomIn, zoomOut, resetZoom, find
}

struct BrowserBinding: Decodable {
    let command: BrowserCommand
    let key: String
    let platform, control, alt, shift: Bool

    var modifiers: NSEvent.ModifierFlags {
        var flags: NSEvent.ModifierFlags = []
        if platform { flags.insert(.command) }
        if control { flags.insert(.control) }
        if alt { flags.insert(.option) }
        if shift { flags.insert(.shift) }
        return flags
    }

    var equivalent: String {
        let function: Int
        switch key {
        case "enter": return "\r"
        case "space": return " "
        case "tab": return "\t"
        case "backspace": return "\u{7f}"
        case "delete": function = NSDeleteFunctionKey
        case "up": function = NSUpArrowFunctionKey
        case "down": function = NSDownArrowFunctionKey
        case "left": function = NSLeftArrowFunctionKey
        case "right": function = NSRightArrowFunctionKey
        case "pageup": function = NSPageUpFunctionKey
        case "pagedown": function = NSPageDownFunctionKey
        case "home": function = NSHomeFunctionKey
        case "end": function = NSEndFunctionKey
        default:
            if key.count == 1 { return key }
            guard key.hasPrefix("f"), let number = Int(key.dropFirst()), (1...20).contains(number) else { return "" }
            function = NSF1FunctionKey + number - 1
        }
        return String(UnicodeScalar(function)!)
    }

    func matches(_ event: NSEvent) -> Bool {
        guard let typed = event.charactersIgnoringModifiers?.lowercased(),
              !typed.isEmpty, typed == equivalent else { return false }
        var flags = event.modifierFlags.intersection([.command, .control, .option, .shift])
        // GPUI represents shifted punctuation as the resulting character.
        if !shift, let c = typed.first, c.isPunctuation || c.isSymbol { flags.remove(.shift) }
        return flags == modifiers
    }
}
