import UIKit

@MainActor
final class ChooserViewController: UIViewController, UITextFieldDelegate, UIGestureRecognizerDelegate {
    enum Action {
        case submit, retry, cancel, remove(String)
    }

    var performAction: ((Action) -> Void)?
    var model = ChooserModel() {
        didSet { if isViewLoaded { render(previous: oldValue) } }
    }

    private let url = UITextField()
    private let name = UITextField()
    private let fields = UIStackView()
    private let recents = UIStackView()
    private let stack = UIStackView()
    private let heading = UILabel()
    private let detail = UILabel()
    private let endpoint = UILabel()
    private let warning = UILabel()
    private let openedFrom = UILabel()
    private let error = UILabel()
    private let submit = UIButton(type: .system)
    private let retry = UIButton(type: .system)
    private let cancel = UIButton(type: .system)
    private let add = UIButton(type: .system)
    private let scroll = UIScrollView()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.keyboardLayoutGuide.followsUndockedKeyboard = false
        view.keyboardLayoutGuide.usesBottomSafeArea = false
        view.backgroundColor = ChooserTheme.background
        view.tintColor = ChooserTheme.accent
        view.accessibilityViewIsModal = true
        let tap = UITapGestureRecognizer(target: self, action: #selector(blur))
        tap.delegate = self
        tap.cancelsTouchesInView = false
        view.addGestureRecognizer(tap)
        scroll.keyboardDismissMode = .onDrag
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        for group in [stack, fields, recents] {
            group.axis = .vertical
            group.spacing = 12
        }
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        let safe = view.safeAreaLayoutGuide
        let guide = scroll.contentLayoutGuide
        let width = stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -40)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: safe.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: safe.trailingAnchor),
            guide.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor),
            stack.topAnchor.constraint(equalTo: guide.topAnchor, constant: 20),
            stack.bottomAnchor.constraint(equalTo: guide.bottomAnchor, constant: -24),
            stack.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            stack.widthAnchor.constraint(lessThanOrEqualToConstant: 520),
            stack.widthAnchor.constraint(lessThanOrEqualTo: scroll.frameLayoutGuide.widthAnchor, constant: -40),
            width
        ])
        let title = label("Garcon", style: .largeTitle)
        title.accessibilityTraits.insert(.header)
        stack.addArrangedSubview(title)
        stack.addArrangedSubview(fields)
        configureLabel(openedFrom, .footnote)
        fields.addArrangedSubview(openedFrom)
        fields.addArrangedSubview(recents)
        configure(add, "Add Server", "server.add", #selector(addServer))
        fields.addArrangedSubview(add)
        configure(url, "Server URL", "https://garcon.example.com/", "server.url")
        url.keyboardType = .URL
        url.autocapitalizationType = .none
        url.autocorrectionType = .no
        url.spellCheckingType = .no
        url.smartDashesType = .no
        url.smartQuotesType = .no
        configureLabel(warning, .footnote)
        warning.textColor = ChooserTheme.danger
        warning.text = "This endpoint is unencrypted. Use HTTPS, or connect only over a trusted network or VPN."
        fields.addArrangedSubview(warning)
        configure(name, "Name (optional)", "Work", "server.name")
        configure(submit, "Open server", "server.open", #selector(openServer))
        submit.backgroundColor = ChooserTheme.accent
        submit.tintColor = ChooserTheme.background
        fields.addArrangedSubview(submit)
        for item in [heading, endpoint, detail, error] {
            configureLabel(item, item === heading ? .title2 : .body)
            stack.addArrangedSubview(item)
        }
        error.textColor = ChooserTheme.danger
        configure(retry, "Retry", "server.retry", #selector(retryConnection))
        configure(cancel, "Cancel", "server.cancel", #selector(cancelAction))
        for item in [retry, cancel] { stack.addArrangedSubview(item) }
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (controller: ChooserViewController, _: UITraitCollection) in
            controller.updateBorders()
        }
        updateBorders()
        render(previous: nil)
    }

    private func configureLabel(_ label: UILabel, _ style: UIFont.TextStyle) {
        label.numberOfLines = 0
        label.font = .preferredFont(forTextStyle: style)
        label.adjustsFontForContentSizeCategory = true
        label.textColor = ChooserTheme.text
    }

    private func label(_ text: String, style: UIFont.TextStyle) -> UILabel {
        let label = UILabel()
        configureLabel(label, style)
        label.text = text
        return label
    }

    private func configure(_ button: UIButton, _ text: String, _ id: String, _ selector: Selector) {
        button.setTitle(text, for: .normal)
        button.accessibilityLabel = text
        button.accessibilityIdentifier = id
        button.titleLabel?.font = .preferredFont(forTextStyle: .headline)
        button.titleLabel?.adjustsFontForContentSizeCategory = true
        button.layer.cornerRadius = 9
        let height = button.heightAnchor.constraint(greaterThanOrEqualToConstant: 48)
        height.priority = UILayoutPriority(999)
        height.isActive = true
        button.addTarget(self, action: selector, for: .touchUpInside)
    }

    private func configure(_ field: UITextField, _ title: String, _ placeholder: String, _ id: String) {
        field.delegate = self
        field.accessibilityLabel = title
        field.accessibilityIdentifier = id
        field.placeholder = placeholder
        field.returnKeyType = .go
        field.font = .preferredFont(forTextStyle: .body)
        field.adjustsFontForContentSizeCategory = true
        field.textColor = ChooserTheme.text
        field.backgroundColor = ChooserTheme.field
        field.layer.borderWidth = 1
        field.layer.cornerRadius = 9
        field.leftView = UIView(frame: CGRect(x: 0, y: 0, width: 12, height: 1))
        field.leftViewMode = .always
        let height = field.heightAnchor.constraint(greaterThanOrEqualToConstant: 50)
        height.priority = UILayoutPriority(999)
        height.isActive = true
        field.addTarget(self, action: #selector(edit(_:)), for: .editingChanged)
        fields.addArrangedSubview(label(title, style: .headline))
        fields.addArrangedSubview(field)
    }

    private func updateBorders() {
        let color = ChooserTheme.border.resolvedColor(with: traitCollection).cgColor
        url.layer.borderColor = color
        name.layer.borderColor = color
    }

    private func render(previous: ChooserModel?) {
        if url.text != model.url { url.text = model.url }
        if name.text != model.name { name.text = model.name }
        warning.isHidden = !model.warnHTTP
        submit.isEnabled = model.canSubmit
        add.isEnabled = model.storageError == nil
        openedFrom.text = model.openedFrom.map { "Opened from: " + $0 }
        openedFrom.isHidden = openedFrom.text == nil
        fields.isHidden = model.status != .selection
        error.text = model.storageError ?? model.error
        error.isHidden = error.text == nil
        cancel.isHidden = !model.canCancel
        retry.isHidden = model.storageError == nil
        endpoint.text = model.name.isEmpty ? model.url : model.name + "\n" + model.url
        switch model.status {
        case .selection:
            heading.text = nil
            detail.text = nil
        case .connecting:
            heading.text = "Connecting"
            detail.text = "Waiting for Garcon..."
        case .failed(let reason):
            heading.text = "Connection not ready"
            detail.text = reason
            retry.isHidden = false
        }
        for label in [endpoint, heading, detail] { label.isHidden = !fields.isHidden }
        recents.isHidden = fields.isHidden || model.recents.isEmpty
        if previous?.recents != model.recents || previous?.names != model.names { rebuildRecents() }
        if previous?.status != model.status || previous?.error != model.error || previous?.storageError != model.storageError {
            if previous?.status != model.status {
                scroll.setContentOffset(.zero, animated: false)
            } else if model.status == .selection && !error.isHidden {
                view.setNeedsLayout()
                view.layoutIfNeeded()
                scroll.layoutIfNeeded()
                let target = error.convert(error.bounds, to: scroll)
                scroll.scrollRectToVisible(target, animated: false)
                if target.maxY > scroll.bounds.maxY {
                    let bottom = min(target.maxY, scroll.contentSize.height)
                    scroll.contentOffset.y = max(0, bottom - scroll.bounds.height)
                }
            }
            if let announcement = error.text ?? heading.text {
                UIAccessibility.post(notification: .announcement, argument: announcement)
            }
        }
    }

    private func rebuildRecents() {
        for row in recents.arrangedSubviews { row.removeFromSuperview() }
        for server in model.recents {
            let select = UIButton(type: .system)
            let remove = UIButton(type: .system)
            var configuration = UIButton.Configuration.plain()
            configuration.title = model.names[server] ?? server
            configuration.subtitle = model.names[server] == nil ? nil : server
            configuration.titleAlignment = .leading
            configuration.titleLineBreakMode = .byCharWrapping
            configuration.subtitleLineBreakMode = .byCharWrapping
            select.configuration = configuration
            select.contentHorizontalAlignment = .leading
            select.addAction(UIAction { [weak self] _ in self?.model.enterURL(server) }, for: .touchUpInside)
            remove.setImage(UIImage(systemName: "trash"), for: .normal)
            remove.accessibilityLabel = "Remove \(server) from recents"
            remove.tintColor = ChooserTheme.danger
            remove.addAction(UIAction { [weak self] _ in self?.performAction?(.remove(server)) }, for: .touchUpInside)
            remove.widthAnchor.constraint(equalToConstant: 48).isActive = true
            let row = UIStackView(arrangedSubviews: [select, remove])
            row.heightAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true
            recents.addArrangedSubview(row)
        }
    }

    @objc private func edit(_ field: UITextField) {
        if field === url { model.enterURL(field.text ?? "") } else { model.enterName(field.text ?? "") }
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var ancestor = touch.view
        while let current = ancestor {
            if current is UIControl { return false }
            ancestor = current.superview
        }
        return true
    }

    @objc private func blur() { view.endEditing(true) }

    @objc private func addServer() {
        model.enterURL("")
        url.becomeFirstResponder()
    }

    @objc private func openServer() {
        guard model.canSubmit else { return }
        blur()
        performAction?(.submit)
    }

    @objc private func retryConnection() { performAction?(.retry) }

    @objc private func cancelAction() {
        guard model.canCancel else { return }
        blur()
        performAction?(.cancel)
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        openServer()
        return false
    }
}
