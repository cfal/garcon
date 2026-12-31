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
    private let header = UIStackView()
    private let logo = UIImageView()
    private let titleLabel = UILabel()
    private let fields = UIStackView()
    private let recentsScroll = UIScrollView()
    private let recents = UIStackView()
    private let stack = UIStackView()
    private let heading = UILabel()
    private let serverName = UILabel()
    private let address = UILabel()
    private let statusContainer = UIView()
    private let detail = UILabel()
    private let urlLabel = UILabel()
    private let nameLabel = UILabel()
    private let warning = UILabel()
    private let error = UILabel()
    private let submit = UIButton(type: .system)
    private let retry = UIButton(type: .system)
    private let cancel = UIButton(type: .system)
    private let add = UIButton(type: .system)
    private let focusRing = UIView()
    private let scroll = UIScrollView()

    private var stackTop: NSLayoutConstraint!
    private var stackBottom: NSLayoutConstraint!
    private var recentsMaxHeight: NSLayoutConstraint!
    private var statusMinHeight: NSLayoutConstraint!
    private var fieldHeights: [NSLayoutConstraint] = []
    private var buttonHeights: [NSLayoutConstraint] = []
    private var urlRingConstraints: [NSLayoutConstraint] = []
    private var nameRingConstraints: [NSLayoutConstraint] = []
    private var lastShortMode: Bool?

    override func viewDidLoad() {
        super.viewDidLoad()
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
            group.spacing = group === recents ? 8 : 0
        }
        stack.translatesAutoresizingMaskIntoConstraints = false
        stack.accessibilityIdentifier = "chooser.stack"
        scroll.addSubview(stack)
        let safe = view.safeAreaLayoutGuide
        let guide = scroll.contentLayoutGuide
        stackTop = stack.topAnchor.constraint(equalTo: guide.topAnchor, constant: 24)
        stackBottom = stack.bottomAnchor.constraint(equalTo: guide.bottomAnchor, constant: -24)
        let maxViewportWidth = stack.widthAnchor.constraint(lessThanOrEqualTo: scroll.frameLayoutGuide.widthAnchor, constant: -48)
        maxViewportWidth.priority = UILayoutPriority(999)
        let stackWidth = stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -48)
        stackWidth.priority = UILayoutPriority(998)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: safe.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: safe.trailingAnchor),
            guide.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor),
            stackTop,
            stackBottom,
            stack.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            stack.widthAnchor.constraint(lessThanOrEqualToConstant: 472),
            maxViewportWidth,
            stackWidth,
        ])

        configureHeader()
        stack.addArrangedSubview(header)
        configureAction(submit, "Open server", "server.open", #selector(openServer))
        configureAction(retry, "Retry", "server.retry", #selector(retryConnection))
        configureAction(cancel, "Cancel", "server.cancel", #selector(cancelAction))
        configureAction(add, "Add Server", "server.add", #selector(addServer))
        stack.addArrangedSubview(fields)
        fields.accessibilityIdentifier = "chooser.fields"
        configureFields()

        for item in [heading, serverName, address] {
            configureLabel(item)
            item.isHidden = true
            stack.addArrangedSubview(item)
        }
        heading.accessibilityIdentifier = "chooser.heading"
        serverName.accessibilityIdentifier = "chooser.serverName"
        address.accessibilityIdentifier = "chooser.connectionURL"
        heading.accessibilityTraits.insert(.header)
        statusContainer.isHidden = true
        statusContainer.accessibilityIdentifier = "chooser.statusBox"
        stack.addArrangedSubview(statusContainer)
        configureLabel(detail)
        detail.accessibilityIdentifier = "chooser.status"
        detail.setContentHuggingPriority(.required, for: .vertical)
        detail.translatesAutoresizingMaskIntoConstraints = false
        statusContainer.addSubview(detail)
        let statusFit = statusContainer.bottomAnchor.constraint(equalTo: detail.bottomAnchor)
        statusFit.priority = .defaultHigh
        NSLayoutConstraint.activate([
            detail.leadingAnchor.constraint(equalTo: statusContainer.leadingAnchor),
            detail.trailingAnchor.constraint(equalTo: statusContainer.trailingAnchor),
            detail.topAnchor.constraint(equalTo: statusContainer.topAnchor),
            statusFit,
        ])

        configureLabel(error)
        error.textColor = ChooserTheme.danger
        error.accessibilityIdentifier = "chooser.error"
        stack.addArrangedSubview(error)
        for item in [retry, cancel] { stack.addArrangedSubview(item) }

        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (controller: ChooserViewController, _: UITraitCollection) in
            controller.applyTheme()
            controller.render(previous: controller.model)
        }
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (controller: ChooserViewController, _: UITraitCollection) in
            controller.applyTheme()
            controller.render(previous: controller.model)
        }
        applyTheme()
        render(previous: nil)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let short = scroll.bounds.height <= 500
        if lastShortMode != short {
            lastShortMode = short
            stackTop.constant = short ? 8 : 24
            stackBottom.constant = short ? -12 : -24
            updateSpacings()
            scroll.layoutIfNeeded()
        }
    }

    private func scaledFont(_ size: CGFloat, _ weight: UIFont.Weight, _ style: UIFont.TextStyle = .body) -> UIFont {
        UIFontMetrics(forTextStyle: style).scaledFont(for: .systemFont(ofSize: size, weight: weight),
                                                      compatibleWith: traitCollection)
    }

    private func metric(_ value: CGFloat) -> CGFloat {
        UIFontMetrics(forTextStyle: .body).scaledValue(for: value, compatibleWith: traitCollection)
    }

    private func configureLabel(_ label: UILabel) {
        label.numberOfLines = 0
        label.textColor = ChooserTheme.text
        label.font = scaledFont(16, .regular)
        label.adjustsFontForContentSizeCategory = false
    }

    private func configureHeader() {
        header.axis = .horizontal
        header.spacing = 12
        header.alignment = .center
        logo.image = UIImage(named: "Logo")
        logo.contentMode = .scaleAspectFit
        logo.isAccessibilityElement = false
        logo.accessibilityIdentifier = "chooser.logo"
        logo.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            logo.widthAnchor.constraint(equalToConstant: 48),
            logo.heightAnchor.constraint(equalToConstant: 48),
        ])
        titleLabel.text = "Garcon"
        titleLabel.numberOfLines = 0
        titleLabel.accessibilityIdentifier = "chooser.title"
        titleLabel.accessibilityTraits.insert(.header)
        header.addArrangedSubview(logo)
        header.addArrangedSubview(titleLabel)
    }

    private func configureFields() {
        recentsScroll.contentInsetAdjustmentBehavior = .never
        recentsScroll.showsHorizontalScrollIndicator = false
        recentsScroll.alwaysBounceVertical = false
        recentsScroll.accessibilityIdentifier = "chooser.recentsList"
        recentsScroll.translatesAutoresizingMaskIntoConstraints = false
        recents.translatesAutoresizingMaskIntoConstraints = false
        recentsScroll.addSubview(recents)
        recentsMaxHeight = recentsScroll.heightAnchor.constraint(lessThanOrEqualToConstant: 200)
        let recentsFit = recentsScroll.heightAnchor.constraint(equalTo: recents.heightAnchor)
        recentsFit.priority = UILayoutPriority(500)
        NSLayoutConstraint.activate([
            recents.leadingAnchor.constraint(equalTo: recentsScroll.contentLayoutGuide.leadingAnchor),
            recents.trailingAnchor.constraint(equalTo: recentsScroll.contentLayoutGuide.trailingAnchor),
            recents.topAnchor.constraint(equalTo: recentsScroll.contentLayoutGuide.topAnchor),
            recents.bottomAnchor.constraint(equalTo: recentsScroll.contentLayoutGuide.bottomAnchor),
            recents.widthAnchor.constraint(equalTo: recentsScroll.frameLayoutGuide.widthAnchor),
            recentsMaxHeight,
            recentsFit,
        ])
        fields.addArrangedSubview(recentsScroll)
        fields.addArrangedSubview(add)

        configureLabel(urlLabel)
        urlLabel.text = "Server URL"
        urlLabel.accessibilityIdentifier = "chooser.urlLabel"
        fields.addArrangedSubview(urlLabel)
        configureField(url, "Server URL", "https://garcon.example.com/", "server.url")
        url.keyboardType = .URL
        url.autocapitalizationType = .none
        url.autocorrectionType = .no
        url.spellCheckingType = .no
        url.smartDashesType = .no
        url.smartQuotesType = .no

        configureLabel(warning)
        warning.textColor = ChooserTheme.danger
        warning.accessibilityIdentifier = "chooser.warning"
        fields.addArrangedSubview(warning)

        configureLabel(nameLabel)
        nameLabel.text = "Name (optional)"
        nameLabel.accessibilityIdentifier = "chooser.nameLabel"
        fields.addArrangedSubview(nameLabel)
        configureField(name, "Name (optional)", "Work", "server.name")
        fields.addArrangedSubview(submit)

        focusRing.backgroundColor = .clear
        focusRing.isUserInteractionEnabled = false
        focusRing.isAccessibilityElement = false
        focusRing.accessibilityIdentifier = "chooser.focusRing"
        focusRing.layer.borderWidth = 3
        focusRing.layer.cornerRadius = 10.5
        focusRing.isHidden = true
        focusRing.translatesAutoresizingMaskIntoConstraints = false
        fields.addSubview(focusRing)
        for field in [url, name] {
            let edges = [
                focusRing.leadingAnchor.constraint(equalTo: field.leadingAnchor, constant: -6),
                focusRing.trailingAnchor.constraint(equalTo: field.trailingAnchor, constant: 6),
                focusRing.topAnchor.constraint(equalTo: field.topAnchor, constant: -6),
                focusRing.bottomAnchor.constraint(equalTo: field.bottomAnchor, constant: 6),
            ]
            if field === url { urlRingConstraints = edges } else { nameRingConstraints = edges }
        }
    }

    private func configureField(_ field: UITextField, _ title: String, _ placeholder: String, _ id: String) {
        field.delegate = self
        field.accessibilityLabel = title
        field.accessibilityIdentifier = id
        field.placeholder = placeholder
        field.returnKeyType = .go
        field.textColor = ChooserTheme.text
        field.tintColor = .systemBlue
        field.backgroundColor = ChooserTheme.field
        field.layer.borderWidth = 1
        field.layer.cornerRadius = 6
        let left = UIView(frame: CGRect(x: 0, y: 0, width: 13, height: 1))
        let right = UIView(frame: CGRect(x: 0, y: 0, width: 13, height: 1))
        left.isUserInteractionEnabled = false
        right.isUserInteractionEnabled = false
        field.leftView = left
        field.leftViewMode = .always
        field.rightView = right
        field.rightViewMode = .always
        let height = field.heightAnchor.constraint(greaterThanOrEqualToConstant: 48)
        height.priority = UILayoutPriority(999)
        height.isActive = true
        fieldHeights.append(height)
        field.addTarget(self, action: #selector(edit(_:)), for: .editingChanged)
        fields.addArrangedSubview(field)
    }

    private func configureAction(_ button: UIButton, _ title: String, _ id: String, _ selector: Selector) {
        button.accessibilityLabel = title
        button.accessibilityIdentifier = id
        let height = button.heightAnchor.constraint(greaterThanOrEqualToConstant: 48)
        height.priority = UILayoutPriority(999)
        height.isActive = true
        buttonHeights.append(height)
        button.addTarget(self, action: selector, for: .touchUpInside)
    }

    private func buttonBackground(_ color: UIColor, bordered: Bool) -> UIBackgroundConfiguration {
        var background = UIBackgroundConfiguration.clear()
        background.backgroundColor = color
        background.cornerRadius = 6
        background.strokeColor = ChooserTheme.border
        background.strokeWidth = bordered ? 1 : 0
        return background
    }

    private func showPresses(_ button: UIButton, background: UIColor, foreground: UIColor) {
        let pressed = ChooserTheme.pressed(background, foreground: foreground)
        button.configurationUpdateHandler = { button in
            button.configuration?.background.backgroundColor = button.isHighlighted ? pressed : background
        }
    }

    private func styleButton(_ button: UIButton, title: String, font: UIFont, foreground: UIColor,
                            background: UIColor, bordered: Bool,
                            insets: NSDirectionalEdgeInsets = NSDirectionalEdgeInsets(top: 10, leading: 16, bottom: 10, trailing: 16)) {
        var configuration = UIButton.Configuration.plain()
        configuration.title = title
        configuration.baseForegroundColor = foreground
        configuration.background = buttonBackground(background, bordered: bordered)
        configuration.cornerStyle = .fixed
        configuration.contentInsets = insets
        configuration.titleLineBreakMode = .byWordWrapping
        configuration.titleAlignment = .center
        configuration.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { incoming in
            var outgoing = incoming
            outgoing.font = font
            outgoing.foregroundColor = foreground
            return outgoing
        }
        button.configuration = configuration
        showPresses(button, background: background, foreground: foreground)
        button.titleLabel?.numberOfLines = 0
        button.tintColor = foreground
    }

    private func applyTheme() {
        let body = scaledFont(16, .regular)
        titleLabel.font = scaledFont(24, .semibold)
        titleLabel.textColor = ChooserTheme.text
        for label in [urlLabel, nameLabel, address] {
            label.font = body
            label.textColor = ChooserTheme.text
        }
        heading.font = scaledFont(20, .bold)
        heading.textColor = ChooserTheme.text
        serverName.font = scaledFont(16, .semibold)
        serverName.textColor = ChooserTheme.text
        error.font = body
        error.textColor = ChooserTheme.danger
        for field in [url, name] {
            field.font = body
            field.textColor = ChooserTheme.text
            field.backgroundColor = ChooserTheme.field
            field.attributedPlaceholder = NSAttributedString(string: field.placeholder ?? "", attributes: [
                .font: body, .foregroundColor: ChooserTheme.placeholder,
            ])
        }
        recentsMaxHeight.constant = min(metric(200), 320)
        for constraint in fieldHeights + buttonHeights { constraint.constant = metric(48) }
        if statusMinHeight == nil {
            statusMinHeight = statusContainer.heightAnchor.constraint(greaterThanOrEqualToConstant: metric(48))
            statusMinHeight.priority = UILayoutPriority(999)
            statusMinHeight.isActive = true
        } else {
            statusMinHeight.constant = metric(48)
        }
        styleButton(submit, title: "Open server", font: scaledFont(16, .semibold), foreground: ChooserTheme.accentText, background: ChooserTheme.accent, bordered: false)
        styleButton(retry, title: "Retry", font: scaledFont(16, .semibold), foreground: ChooserTheme.accentText, background: ChooserTheme.accent, bordered: false)
        styleButton(add, title: "Add Server", font: scaledFont(16, .semibold), foreground: ChooserTheme.text, background: ChooserTheme.field, bordered: true)
        styleButton(cancel, title: "Cancel", font: scaledFont(16, .semibold), foreground: ChooserTheme.text, background: ChooserTheme.field, bordered: true)
        updateBorderColors()
        rebuildRecents()
    }

    private func updateBorderColors() {
        let border = ChooserTheme.border.resolvedColor(with: traitCollection).cgColor
        url.layer.borderColor = border
        name.layer.borderColor = border
        focusRing.layer.borderColor = ChooserTheme.accent.resolvedColor(with: traitCollection).cgColor
    }

    private func setLineHeight(_ label: UILabel, _ text: String?, _ font: UIFont, _ color: UIColor, _ lineHeight: CGFloat) {
        guard let text, !text.isEmpty else {
            label.text = nil
            label.attributedText = nil
            return
        }
        let style = NSMutableParagraphStyle()
        style.minimumLineHeight = lineHeight
        style.maximumLineHeight = lineHeight
        style.lineBreakMode = .byWordWrapping
        label.attributedText = NSAttributedString(string: text, attributes: [
            .font: font, .foregroundColor: color, .paragraphStyle: style,
        ])
    }

    private func render(previous: ChooserModel?) {
        if url.text != model.url { url.text = model.url }
        if name.text != model.name { name.text = model.name }
        warning.isHidden = !model.warnHTTP
        setLineHeight(warning, "This endpoint is unencrypted. Use HTTPS, or connect only over a trusted network or VPN.",
                      scaledFont(14, .regular), ChooserTheme.danger, metric(21))

        submit.isEnabled = model.canSubmit
        submit.alpha = submit.isEnabled ? 1 : 0.55
        add.isEnabled = model.storageError == nil
        add.alpha = add.isEnabled ? 1 : 0.55

        let selection = model.status == .selection
        fields.isHidden = !selection
        heading.isHidden = selection
        serverName.isHidden = selection
        address.isHidden = selection
        statusContainer.isHidden = selection

        let parsed = try? Deployment.parse(model.url)
        switch model.status {
        case .selection:
            heading.text = nil
            serverName.text = nil
            address.text = nil
            detail.attributedText = nil
            detail.text = nil
        case .connecting:
            heading.text = "Connecting"
            serverName.text = model.name.isEmpty ? (parsed?.url.hostText ?? model.url) : model.name
            address.text = parsed?.url.text ?? model.url
            setLineHeight(detail, "Waiting for Garcon...", scaledFont(16, .regular), ChooserTheme.text, metric(24))
        case .failed(let reason):
            heading.text = "Connection not ready"
            serverName.text = model.name.isEmpty ? (parsed?.url.hostText ?? model.url) : model.name
            address.text = parsed?.url.text ?? model.url
            setLineHeight(detail, reason, scaledFont(16, .regular), ChooserTheme.text, metric(24))
        }

        error.text = model.storageError ?? model.error
        error.isHidden = error.text == nil
        retry.isHidden = selection && model.storageError == nil
        retry.isEnabled = model.status != .connecting
        retry.alpha = retry.isEnabled ? 1 : 0.55
        cancel.isHidden = !model.canCancel

        recentsScroll.isHidden = !selection || model.recents.isEmpty
        if previous?.recents != model.recents || previous?.names != model.names {
            rebuildRecents()
        }
        updateSpacings()
        updateFocusRing()
        if previous?.status != model.status || previous?.error != model.error || previous?.storageError != model.storageError {
            if previous?.status != model.status {
                scroll.setContentOffset(.zero, animated: false)
            } else if selection && !error.isHidden {
                view.setNeedsLayout()
                view.layoutIfNeeded()
                scroll.layoutIfNeeded()
                let target = error.convert(error.bounds, to: scroll)
                scroll.scrollRectToVisible(target, animated: false)
            }
            if let announcement = error.text ?? heading.text, previous != nil {
                UIAccessibility.post(notification: .announcement, argument: announcement)
            }
        }
    }

    private func updateSpacings() {
        let short = lastShortMode ?? (view.bounds.height <= 500)
        fields.setCustomSpacing(24, after: recentsScroll)
        fields.setCustomSpacing(20, after: add)
        fields.setCustomSpacing(8, after: urlLabel)
        fields.setCustomSpacing(model.warnHTTP ? 8 : 16, after: url)
        fields.setCustomSpacing(16, after: warning)
        fields.setCustomSpacing(8, after: nameLabel)
        fields.setCustomSpacing(short ? 8 : 20, after: name)

        let firstIsRecents = !recentsScroll.isHidden
        let headerGap: CGFloat = short ? (firstIsRecents ? 16 : 8) : 36
        stack.setCustomSpacing(headerGap, after: header)
        stack.setCustomSpacing(18, after: heading)
        stack.setCustomSpacing(16, after: serverName)
        stack.setCustomSpacing(16, after: address)
        stack.setCustomSpacing(error.isHidden ? 28 : 12, after: statusContainer)
        stack.setCustomSpacing(12, after: fields)
        stack.setCustomSpacing(12, after: error)
        stack.setCustomSpacing(12, after: retry)
    }

    private func updateFocusRing() {
        guard isViewLoaded else { return }
        let active: UITextField? = url.isFirstResponder ? url : (name.isFirstResponder ? name : nil)
        NSLayoutConstraint.deactivate(urlRingConstraints + nameRingConstraints)
        focusRing.isHidden = active == nil || model.status != .selection
        guard let active, !focusRing.isHidden else { return }
        NSLayoutConstraint.activate(active === url ? urlRingConstraints : nameRingConstraints)
        guard view.window != nil else { return }
        UIView.performWithoutAnimation {
            fields.layoutIfNeeded()
        }
    }

    private func rebuildRecents() {
        for row in recents.arrangedSubviews { row.removeFromSuperview() }
        let nameFont = scaledFont(16, .semibold)
        let addressFont = scaledFont(13, .regular, .footnote)
        let textColor = ChooserTheme.text
        for server in model.recents {
            let named = model.names[server]
            let select = UIButton(type: .system)
            var configuration = UIButton.Configuration.plain()
            configuration.title = named ?? server
            configuration.subtitle = named == nil ? nil : server
            configuration.baseForegroundColor = textColor
            configuration.background = buttonBackground(ChooserTheme.field, bordered: true)
            configuration.cornerStyle = .fixed
            configuration.contentInsets = NSDirectionalEdgeInsets(top: 11, leading: 17, bottom: 11, trailing: 17)
            configuration.titleAlignment = .leading
            configuration.titlePadding = 0
            configuration.titleLineBreakMode = .byCharWrapping
            configuration.subtitleLineBreakMode = .byCharWrapping
            configuration.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { incoming in
                var outgoing = incoming
                outgoing.font = nameFont
                outgoing.foregroundColor = textColor
                return outgoing
            }
            configuration.subtitleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { incoming in
                var outgoing = incoming
                outgoing.font = addressFont
                outgoing.foregroundColor = textColor
                return outgoing
            }
            select.configuration = configuration
            showPresses(select, background: ChooserTheme.field, foreground: textColor)
            select.contentHorizontalAlignment = .leading
            select.titleLabel?.numberOfLines = 0
            select.subtitleLabel?.numberOfLines = 0
            select.accessibilityIdentifier = "server.recent"
            select.addAction(UIAction { [weak self] _ in self?.selectSavedServer(server) }, for: .touchUpInside)
            let selectHeight = select.heightAnchor.constraint(greaterThanOrEqualToConstant: metric(48))
            selectHeight.priority = UILayoutPriority(999)
            selectHeight.isActive = true

            let remove = UIButton(type: .system)
            styleButton(remove, title: "-", font: nameFont, foreground: ChooserTheme.text, background: ChooserTheme.field,
                        bordered: true, insets: NSDirectionalEdgeInsets(top: 11, leading: 4, bottom: 11, trailing: 4))
            remove.accessibilityLabel = "Remove \(server) from recents"
            remove.accessibilityIdentifier = "server.recent.remove"
            remove.widthAnchor.constraint(equalToConstant: 48).isActive = true
            remove.addAction(UIAction { [weak self] _ in self?.performAction?(.remove(server)) }, for: .touchUpInside)

            let row = UIStackView(arrangedSubviews: [select, remove])
            row.axis = .horizontal
            row.spacing = 8
            row.alignment = .fill
            recents.addArrangedSubview(row)
        }
    }

    @objc private func edit(_ field: UITextField) {
        if field === url { model.enterURL(field.text ?? "") } else { model.enterName(field.text ?? "") }
    }

    private func selectSavedServer(_ server: String) {
        guard model.status == .selection else { return }
        view.endEditing(true)
        model.enterURL(server)
        view.setNeedsLayout()
        view.layoutIfNeeded()
        scroll.layoutIfNeeded()
        let target = url.convert(url.bounds, to: scroll)
        if !scroll.bounds.contains(target) {
            scroll.scrollRectToVisible(target.insetBy(dx: 0, dy: -8), animated: false)
        }
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var ancestor = touch.view
        while let current = ancestor {
            if current is UIControl { return false }
            ancestor = current.superview
        }
        return true
    }

    func textFieldDidBeginEditing(_ textField: UITextField) {
        updateFocusRing()
    }

    func textFieldDidEndEditing(_ textField: UITextField) {
        updateFocusRing()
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
        performAction?(.cancel)
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        openServer()
        return false
    }
}
