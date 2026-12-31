import UIKit
import WebKit

@MainActor
final class GarconWebView: WKWebView {
    var pointer = PointerPolicy()
    private var clearingAssistant = false

    override var inputAssistantItem: UITextInputAssistantItem {
        let item = super.inputAssistantItem
        if UIDevice.current.userInterfaceIdiom == .pad && !clearingAssistant {
            clearingAssistant = true
            defer { clearingAssistant = false }
            if !item.leadingBarButtonGroups.isEmpty { item.leadingBarButtonGroups = [] }
            if !item.trailingBarButtonGroups.isEmpty { item.trailingBarButtonGroups = [] }
        }
        return item
    }

    override var inputAccessoryView: UIView? {
        UIDevice.current.userInterfaceIdiom == .pad ? nil : super.inputAccessoryView
    }

    override func buildMenu(with builder: UIMenuBuilder) {
        super.buildMenu(with: builder)
        guard builder.system == .context, pointer.consumeSuppression() else { return }
        let menus: [UIMenu.Identifier] = [
            .standardEdit, .lookup, .share, .replace, .format, .textStyle, .speech,
            .autoFill, .learn, .spelling, .substitutions, .transformations, .find, .undoRedo
        ]
        for menu in menus { builder.remove(menu: menu) }
    }
}
