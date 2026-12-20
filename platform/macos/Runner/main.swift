// The day Runner (DESIGN.md §17.1): a thin native shell. The Rust staticlib (built by the
// `day xcode-backend build` script phase) exports day_main, which boots the AppKit app.
import AppKit
import Carbon.HIToolbox

@_silgen_name("day_main")
func day_main()

// Day gives each menu command one key equivalent. Dispatch aliases through
// the live menu so the original action and its enabled state stay in sync.
private func command(_ bar: NSMenu, _ key: String, _ flags: NSEvent.ModifierFlags) -> NSMenuItem? {
    for menu in bar.items.compactMap(\.submenu) {
        if let item = menu.items.first(where: {
            $0.keyEquivalent == key && $0.keyEquivalentModifierMask == flags && $0.isEnabled
        }) {
            return item
        }
    }
    return nil
}

private func alternateCommand(_ event: NSEvent, in window: NSWindow, bar: NSMenu) -> NSMenuItem? {
    let flags = event.modifierFlags.intersection([.command, .control, .option, .shift])
    let code = Int(event.keyCode)
    if code == kVK_Tab && (flags == .control || flags == [.control, .shift]) {
        return command(bar, flags.contains(.shift) ? "{" : "}", [.command, .shift])
    }
    if flags == [.command, .option] {
        switch event.charactersIgnoringModifiers?.lowercased() {
        case "l": return command(bar, "j", .command)
        case "r": return command(bar, "r", [.command, .shift])
        default: return nil
        }
    }
    if flags == .command && event.charactersIgnoringModifiers == "=" {
        return command(bar, "+", .command)
    }
    if flags == .shift && (code == kVK_Return || code == kVK_ANSI_KeypadEnter),
       let field = window.firstResponder as? NSTextView, field.isFieldEditor, !field.hasMarkedText(),
       command(bar, "\u{1b}", []) != nil {
        return command(bar, "g", [.command, .shift])
    }
    // Native field editors own Escape and line navigation.
    guard !(window.firstResponder is NSText) else { return nil }
    if flags.isEmpty && code == kVK_Escape && command(bar, "\u{1b}", []) == nil {
        return command(bar, ".", .command)
    }
    if flags == .command && (code == kVK_LeftArrow || code == kVK_RightArrow) {
        // WebKit exposes an input context while editing a form field or
        // contenteditable, even when selectedRange() returns NSNotFound.
        guard (window.firstResponder as? NSView)?.inputContext == nil else { return nil }
        return command(bar, code == kVK_LeftArrow ? "[" : "]", .command)
    }
    return nil
}

NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
    guard let window = event.window, window === NSApp.mainWindow,
          window.isKeyWindow, window.attachedSheet == nil, NSApp.modalWindow == nil,
          let bar = NSApp.mainMenu, let item = alternateCommand(event, in: window, bar: bar),
          let menu = item.menu else { return event }
    menu.performActionForItem(at: menu.index(of: item))
    return nil
}

day_main()
