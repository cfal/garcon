import UIKit

@MainActor
final class GarconWindow: UIWindow {
    private weak var swallowedPress: UIPress?
    private weak var swallowedTouch: UITouch?

    func resetInput() {
        swallowedPress = nil
        swallowedTouch = nil
    }

    override func sendEvent(_ event: UIEvent) {
        if let controller = rootViewController as? SceneController {
            if let presses = event as? UIPressesEvent {
                controller.interactiveSession?.notePasteKeyPresses(presses.allPresses)
                if consume(presses.allPresses, controller) { return }
            } else if event.type == .touches && consumeTouches(event, controller) {
                return
            }
        }
        super.sendEvent(event)
    }

    static func steerKey(_ code: UIKeyboardHIDUsage, modifiers: UIKeyModifierFlags) -> Bool {
        let mask: UIKeyModifierFlags = [.control, .shift, .alternate, .command]
        return (code == .keyboardReturnOrEnter || code == .keypadEnter)
            && modifiers.intersection(mask) == .control
    }

    private func consume(_ presses: Set<UIPress>, _ controller: SceneController) -> Bool {
        let moving = presses.filter { $0.phase != .stationary }
        if let tracked = swallowedPress, presses.contains(tracked) {
            if tracked.phase == .ended || tracked.phase == .cancelled { swallowedPress = nil }
            return moving.count == 1 && moving.contains(tracked)
        }
        swallowedPress = nil
        guard moving.count == 1, let press = moving.first, press.phase == .began,
              let key = press.key, Self.steerKey(key.keyCode, modifiers: key.modifierFlags),
              let session = controller.interactiveSession, session.steerActive else { return false }
        swallowedPress = press
        session.steer()
        return true
    }

    static func secondary(_ buttons: UIEvent.ButtonMask, modifiers: UIKeyModifierFlags) -> Bool {
        buttons == .secondary || (buttons == .primary && modifiers.contains(.control)
            && modifiers.intersection([.alternate, .command]).isEmpty)
    }

    private func consumeTouches(_ event: UIEvent, _ controller: SceneController) -> Bool {
        guard let touches = event.allTouches, !touches.isEmpty else {
            swallowedTouch = nil
            return false
        }
        if let tracked = swallowedTouch, touches.contains(tracked) {
            if touches.contains(where: { $0 !== tracked && $0.phase == .began }) {
                controller.live?.webView.pointer.clearSuppression()
            }
            if tracked.phase == .ended || tracked.phase == .cancelled {
                swallowedTouch = nil
                return touches.allSatisfy { $0 === tracked || $0.phase == .stationary }
            }
            return touches.count == 1
        }
        swallowedTouch = nil
        guard touches.contains(where: { $0.phase == .began }) else { return false }
        guard touches.count == 1, let touch = touches.first, touch.type == .indirectPointer,
              Self.secondary(event.buttonMask, modifiers: event.modifierFlags),
              let session = controller.interactiveSession,
              session.secondary(at: touch.location(in: session.webView), flags: event.modifierFlags) else {
            controller.live?.webView.pointer.clearSuppression()
            return false
        }
        swallowedTouch = touch
        return true
    }
}
