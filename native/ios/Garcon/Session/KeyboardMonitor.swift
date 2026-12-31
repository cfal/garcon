import GameController
import UIKit

@MainActor
final class KeyboardMonitor: NSObject {
    struct Environment: Equatable, Sendable {
        let hardware: Bool
        let height: Int
    }

    private weak var session: BrowserSession?
    private(set) var height = 0
    static var hardware: Bool { GCKeyboard.coalesced != nil }

    static func dockedHeight(_ frame: CGRect, in bounds: CGRect) -> Int {
        let visible = frame.intersection(bounds)
        guard !visible.isNull, visible.height >= 80, visible.width >= bounds.width * 0.85,
              abs(bounds.maxY - visible.maxY) <= 2 else { return 0 }
        return Int(visible.height.rounded())
    }

    func start(_ session: BrowserSession) {
        self.session = session
        let center = NotificationCenter.default
        for name in [UIResponder.keyboardWillShowNotification, UIResponder.keyboardWillChangeFrameNotification,
                     UIResponder.keyboardDidChangeFrameNotification, UIResponder.keyboardWillHideNotification,
                     UIResponder.keyboardDidHideNotification, UIScene.didActivateNotification,
                     UIApplication.didBecomeActiveNotification, UIApplication.willResignActiveNotification] {
            center.addObserver(self, selector: #selector(changed(_:)), name: name, object: nil)
        }
        for name in [Notification.Name.GCKeyboardDidConnect, .GCKeyboardDidDisconnect] {
            center.addObserver(self, selector: #selector(hardwareChanged(_:)), name: name, object: nil)
        }
    }

    func stop() {
        NotificationCenter.default.removeObserver(self)
        session = nil
    }

    @objc private nonisolated func hardwareChanged(_ notification: Notification) {
        Task { @MainActor [weak self] in self?.session?.publishEnvironment() }
    }

    @objc private func changed(_ notification: Notification) {
        guard let session, let parent = session.webView.superview else { return }
        switch notification.name {
        case UIApplication.willResignActiveNotification:
            session.resetInput()
            return
        case UIResponder.keyboardWillHideNotification, UIResponder.keyboardDidHideNotification:
            height = 0
        case UIResponder.keyboardWillShowNotification, UIResponder.keyboardWillChangeFrameNotification:
            _ = session.webView.inputAssistantItem
            DispatchQueue.main.async { [weak session] in
                guard let session, !session.isRetired else { return }
                _ = session.webView.inputAssistantItem
            }
            if let frame = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect,
               let window = parent.window, let screen = window.windowScene?.screen {
                let local = parent.convert(window.convert(frame, from: screen.coordinateSpace), from: window)
                height = Self.dockedHeight(local, in: parent.bounds)
            }
        default:
            if notification.name == UIResponder.keyboardDidChangeFrameNotification {
                _ = session.webView.inputAssistantItem
            }
            height = Self.dockedHeight(parent.keyboardLayoutGuide.layoutFrame, in: parent.bounds)
        }
        session.publishEnvironment()
    }
}
