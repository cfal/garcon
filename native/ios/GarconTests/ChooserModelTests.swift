import UIKit
import XCTest
@testable import Garcon

final class ChooserModelTests: XCTestCase {
    func testDraftAndNameLookup() {
        var model = ChooserModel()
        let url = "http://example.test/work/"
        model.update(lastURL: url, recents: [url], names: [url: "Work"])
        XCTAssertEqual(model.name, "Work")
        XCTAssertTrue(model.warnHTTP)
        XCTAssertTrue(model.canSubmit)
        model.enterURL("https://other.test")
        XCTAssertFalse(model.warnHTTP)
        XCTAssertEqual(model.name, "")
        model.enterURL("http://EXAMPLE.test/work")
        XCTAssertEqual(model.name, "Work")
        model.enterName("Draft")
        model.update(lastURL: nil, recents: [], names: [:])
        XCTAssertEqual(model.url, "http://EXAMPLE.test/work")
        XCTAssertEqual(model.name, "Draft")
        XCTAssertTrue(model.recents.isEmpty)
    }

    func testSubmittedPrefillSurvivesSiblingSelection() {
        var model = ChooserModel()
        let first = "https://first.test/"
        let second = "https://second.test/"
        model.update(lastURL: first, recents: [first], names: [first: "First"])
        model.markSubmitted()
        for status in [ChooserModel.Status.connecting, .failed("Unavailable"), .selection] {
            model.status = status
            model.update(lastURL: second, recents: [second, first], names: [second: "Second"])
            XCTAssertEqual(model.url, first)
            XCTAssertEqual(model.name, "First")
            XCTAssertEqual(model.recents, [second, first])
        }
    }

    func testAttemptAndSettingsGates() {
        var model = ChooserModel()
        XCTAssertFalse(model.canCancel)
        model.enterURL("https://example.test/")
        for status in [ChooserModel.Status.connecting, .failed("Network")] {
            model.status = status
            XCTAssertFalse(model.canSubmit)
            XCTAssertTrue(model.canCancel)
        }
        model.status = .selection
        XCTAssertEqual(model.url, "https://example.test/")
        XCTAssertTrue(model.canSubmit)
        model.storageError = "Corrupt"
        XCTAssertFalse(model.canSubmit)
        model.canDismiss = true
        XCTAssertTrue(model.canCancel)
    }

    @MainActor
    func testLongRecentsKeepValidationAndEditingInView() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppDelegate()
        app.loadStore { try SelectionStore(file: dir.appendingPathComponent("servers.json")) }
        let controller = try mountScene(app, id: "small", frame: CGRect(x: 0, y: 0, width: 320, height: 568))
        defer {
            controller.disconnect()
            controller.view.removeFromSuperview()
        }
        controller.connect(.restore)
        let chooser = try XCTUnwrap(controller.children.first as? ChooserViewController)
        let recents = (0..<15).map { "https://server\($0).test/" }
        chooser.model.update(lastURL: nil, recents: recents, names: [:])
        chooser.model.enterURL("invalid")
        controller.view.layoutIfNeeded()
        let scroll = try XCTUnwrap(chooser.view.subviews.compactMap { $0 as? UIScrollView }.first)
        let stack = try XCTUnwrap(scroll.subviews.compactMap { $0 as? UIStackView }.first)
        XCTAssertGreaterThan(scroll.bounds.height, 400)
        let bottom = scroll.contentSize.height - scroll.bounds.height
        XCTAssertGreaterThan(bottom, 0)
        scroll.contentOffset.y = bottom
        chooser.performAction?(.submit)
        XCTAssertEqual(chooser.model.error, PolicyError.incomplete.message)
        let error = try XCTUnwrap(stack.arrangedSubviews.compactMap { $0 as? UILabel }
            .first { $0.text == chooser.model.error })
        XCTAssertFalse(error.isHidden)
        let rect = error.convert(error.bounds, to: scroll)
        XCTAssertTrue(scroll.bounds.insetBy(dx: -1, dy: -1).contains(rect),
                      "bounds \(scroll.bounds), contentSize \(scroll.contentSize), rect \(rect)")
        scroll.contentOffset.y = bottom - 30
        let beforeEdit = scroll.contentOffset
        chooser.model.enterURL("https://corrected.test/")
        controller.view.layoutIfNeeded()
        XCTAssertNil(chooser.model.error)
        XCTAssertEqual(scroll.contentOffset, beforeEdit)
        XCTAssertGreaterThan(scroll.contentOffset.y, 0)
    }

    @MainActor
    private func mountChooser(width: CGFloat, height: CGFloat, style: UIUserInterfaceStyle = .light,
                              contentSizeCategory: UIContentSizeCategory? = nil) throws -> (UIViewController, ChooserViewController) {
        let window = try keyWindow()
        let host = UIViewController()
        host.view.frame = CGRect(x: 0, y: 0, width: width, height: height)
        window.addSubview(host.view)
        let chooser = ChooserViewController()
        chooser.overrideUserInterfaceStyle = style
        host.addChild(chooser)
        if let contentSizeCategory {
            chooser.traitOverrides.preferredContentSizeCategory = contentSizeCategory
        }
        host.view.addSubview(chooser.view)
        chooser.view.frame = host.view.bounds
        chooser.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        chooser.didMove(toParent: host)
        host.view.layoutIfNeeded()
        chooser.view.layoutIfNeeded()
        return (host, chooser)
    }

    @MainActor
    private func cleanup(_ mounted: (UIViewController, ChooserViewController)) {
        mounted.1.view.endEditing(true)
        mounted.0.view.removeFromSuperview()
        mounted.1.removeFromParent()
    }

    @MainActor
    private func viewByID<T: UIView>(_ type: T.Type, _ id: String, in root: UIView) -> T? {
        if let match = root as? T, match.accessibilityIdentifier == id { return match }
        for child in root.subviews {
            if let found = viewByID(type, id, in: child) { return found }
        }
        return nil
    }

    @MainActor
    private func viewsByID<T: UIView>(_ type: T.Type, _ id: String, in root: UIView) -> [T] {
        var result: [T] = []
        if let match = root as? T, match.accessibilityIdentifier == id { result.append(match) }
        for child in root.subviews { result.append(contentsOf: viewsByID(type, id, in: child)) }
        return result
    }

    @MainActor
    private func isShown(_ view: UIView, under root: UIView) -> Bool {
        guard view.isDescendant(of: root) else { return false }
        var current: UIView? = view
        while let item = current {
            if item.isHidden { return false }
            if item === root { return true }
            current = item.superview
        }
        return false
    }

    private func components(_ color: UIColor, _ traits: UITraitCollection) -> [CGFloat] {
        var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0, alpha: CGFloat = 0
        color.resolvedColor(with: traits).getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        return [red, green, blue, alpha]
    }

    private func assertColor(_ actual: UIColor?, _ expected: UIColor, _ traits: UITraitCollection,
                             file: StaticString = #filePath, line: UInt = #line) {
        guard let actual else {
            XCTFail("Expected non-nil color", file: file, line: line)
            return
        }
        let lhs = components(actual, traits), rhs = components(expected, traits)
        for index in 0..<4 {
            XCTAssertEqual(lhs[index], rhs[index], accuracy: 0.01, file: file, line: line)
        }
    }

    @MainActor
    private func assertBorder(_ view: UIView, _ expected: UIColor, _ traits: UITraitCollection,
                              file: StaticString = #filePath, line: UInt = #line) {
        guard let cgColor = view.layer.borderColor else {
            XCTFail("Expected border color", file: file, line: line)
            return
        }
        assertColor(UIColor(cgColor: cgColor), expected, traits, file: file, line: line)
    }

    @MainActor
    private func assertButton(_ button: UIButton, color: UIColor, bordered: Bool, _ traits: UITraitCollection,
                              file: StaticString = #filePath, line: UInt = #line) {
        guard let configuration = button.configuration else {
            XCTFail("Expected a button configuration", file: file, line: line)
            return
        }
        let background = configuration.background
        XCTAssertEqual(configuration.cornerStyle, .fixed, file: file, line: line)
        XCTAssertEqual(background.cornerRadius, 6, file: file, line: line)
        XCTAssertEqual(background.strokeWidth, bordered ? 1 : 0, file: file, line: line)
        assertColor(background.backgroundColor, color, traits, file: file, line: line)
        if bordered { assertColor(background.strokeColor, ChooserTheme.border, traits, file: file, line: line) }
    }

    @MainActor
    private func pixel(_ point: CGPoint, of button: UIButton, in root: UIView) throws -> UIColor {
        let position = button.convert(point, to: root)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.preferredRange = .standard
        let image = UIGraphicsImageRenderer(size: CGSize(width: 1, height: 1), format: format).image { _ in
            root.drawHierarchy(in: CGRect(origin: CGPoint(x: -position.x, y: -position.y), size: root.bounds.size),
                               afterScreenUpdates: true)
        }
        var bytes = [UInt8](repeating: 0, count: 4)
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
        let source = try XCTUnwrap(image.cgImage)
        try bytes.withUnsafeMutableBytes { buffer in
            let context = try XCTUnwrap(CGContext(data: buffer.baseAddress, width: 1, height: 1, bitsPerComponent: 8,
                                                  bytesPerRow: 4, space: space,
                                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
            context.draw(source, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        }
        return UIColor(red: CGFloat(bytes[0]) / 255, green: CGFloat(bytes[1]) / 255,
                       blue: CGFloat(bytes[2]) / 255, alpha: CGFloat(bytes[3]) / 255)
    }

    @MainActor
    private func assertPixel(_ point: CGPoint, of button: UIButton, in root: UIView, _ expected: UIColor,
                             settlingFor timeout: TimeInterval = 0,
                             file: StaticString = #filePath, line: UInt = #line) throws {
        let traits = root.traitCollection
        let target = components(expected, traits)
        let deadline = Date().addingTimeInterval(timeout)
        var actual = try pixel(point, of: button, in: root)
        while Date() < deadline, zip(components(actual, traits), target).contains(where: { abs($0 - $1) > 0.01 }) {
            RunLoop.current.run(until: Date().addingTimeInterval(0.05))
            actual = try pixel(point, of: button, in: root)
        }
        assertColor(actual, expected, traits, file: file, line: line)
    }

    @MainActor
    private func labelFont(_ label: UILabel) -> UIFont {
        if let text = label.attributedText, text.length > 0, let font = text.attribute(.font, at: 0, effectiveRange: nil) as? UIFont {
            return font
        }
        return label.font
    }

    @MainActor
    private func labelColor(_ label: UILabel) -> UIColor? {
        if let text = label.attributedText, text.length > 0,
           let color = text.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? UIColor {
            return color
        }
        return label.textColor
    }

    private func expectedFont(_ size: CGFloat, _ weight: UIFont.Weight, _ traits: UITraitCollection? = nil) -> UIFont {
        UIFontMetrics(forTextStyle: .body).scaledFont(for: .systemFont(ofSize: size, weight: weight), compatibleWith: traits)
    }

    private func rgb(_ hex: Int) -> UIColor {
        UIColor(red: CGFloat(hex >> 16) / 255, green: CGFloat((hex >> 8) & 255) / 255,
                blue: CGFloat(hex & 255) / 255, alpha: 1)
    }

    @MainActor
    private func assertRingAround(_ ring: UIView, _ field: UIView, in root: UIView,
                                  file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertFalse(ring.isHidden, file: file, line: line)
        let ringRect = ring.convert(ring.bounds, to: root)
        let fieldRect = field.convert(field.bounds, to: root)
        XCTAssertGreaterThan(fieldRect.width, 0, file: file, line: line)
        XCTAssertGreaterThan(ringRect.width, 0, file: file, line: line)
        XCTAssertEqual(fieldRect.minX - ringRect.minX, 6, accuracy: 0.5, file: file, line: line)
        XCTAssertEqual(ringRect.maxX - fieldRect.maxX, 6, accuracy: 0.5, file: file, line: line)
        XCTAssertEqual(fieldRect.minY - ringRect.minY, 6, accuracy: 0.5, file: file, line: line)
        XCTAssertEqual(ringRect.maxY - fieldRect.maxY, 6, accuracy: 0.5, file: file, line: line)
    }

    @MainActor
    func testChooserHeaderLogoAndContentWidths() throws {
        let compact = try mountChooser(width: 402, height: 700)
        defer { cleanup(compact) }
        let view = compact.1.view!
        let logo = try XCTUnwrap(viewByID(UIImageView.self, "chooser.logo", in: view))
        XCTAssertNotNil(logo.image)
        let garcon = try XCTUnwrap(viewByID(UILabel.self, "chooser.title", in: view))
        XCTAssertEqual(garcon.text, "Garcon")
        let add = try XCTUnwrap(viewByID(UIButton.self, "server.add", in: view))
        let logoFrame = logo.convert(logo.bounds, to: view)
        let titleFrame = garcon.convert(garcon.bounds, to: view)
        let addFrame = add.convert(add.bounds, to: view)
        XCTAssertEqual(logoFrame.width, 48, accuracy: 0.5)
        XCTAssertEqual(logoFrame.height, 48, accuracy: 0.5)
        XCTAssertEqual(logoFrame.minY, view.safeAreaInsets.top + 24, accuracy: 1)
        XCTAssertEqual(logoFrame.minX, 24, accuracy: 1)
        XCTAssertEqual(titleFrame.minX - logoFrame.maxX, 12, accuracy: 0.5)
        XCTAssertEqual(garcon.font.fontName, expectedFont(24, .semibold, view.traitCollection).fontName)
        XCTAssertEqual(garcon.font.pointSize, expectedFont(24, .semibold, view.traitCollection).pointSize, accuracy: 0.5)
        XCTAssertEqual(addFrame.minY - logoFrame.maxY, 36, accuracy: 1)
        XCTAssertEqual(addFrame.minX, 24, accuracy: 1)
        XCTAssertEqual(addFrame.width, 354, accuracy: 1)

        let wide = try mountChooser(width: 768, height: 1100)
        defer { cleanup(wide) }
        let wideView = wide.1.view!
        let wideAdd = try XCTUnwrap(viewByID(UIButton.self, "server.add", in: wideView))
        let wideFrame = wideAdd.convert(wideAdd.bounds, to: wideView)
        let wideContent = wideView.bounds.width - wideView.safeAreaInsets.left - wideView.safeAreaInsets.right
        XCTAssertEqual(wideFrame.width, 472, accuracy: 1)
        XCTAssertEqual(wideFrame.minX - wideView.safeAreaInsets.left, (wideContent - 472) / 2, accuracy: 1)
        var saved = ChooserModel()
        saved.update(lastURL: nil, recents: (0..<4).map { "https://saved\($0).example.test/" }, names: [:])
        wide.1.model = saved
        wideView.layoutIfNeeded()
        XCTAssertEqual(wideAdd.frame.width, 472, accuracy: 1)
    }

    @MainActor
    func testConnectingRetryAndHostFallback() throws {
        let mounted = try mountChooser(width: 402, height: 700)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let traits = view.traitCollection
        var model = ChooserModel()
        model.enterURL("http://127.0.0.1:19322")
        model.status = .connecting
        chooser.model = model
        view.layoutIfNeeded()

        let retry = try XCTUnwrap(viewByID(UIButton.self, "server.retry", in: view))
        let cancel = try XCTUnwrap(viewByID(UIButton.self, "server.cancel", in: view))
        let heading = try XCTUnwrap(viewByID(UILabel.self, "chooser.heading", in: view))
        let serverName = try XCTUnwrap(viewByID(UILabel.self, "chooser.serverName", in: view))
        let address = try XCTUnwrap(viewByID(UILabel.self, "chooser.connectionURL", in: view))
        let status = try XCTUnwrap(viewByID(UILabel.self, "chooser.status", in: view))
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let logo = try XCTUnwrap(viewByID(UIImageView.self, "chooser.logo", in: view))

        XCTAssertFalse(retry.isHidden)
        XCTAssertFalse(retry.isEnabled)
        XCTAssertEqual(retry.alpha, 0.55, accuracy: 0.001)
        assertButton(retry, color: rgb(0x096b4b), bordered: false, traits)
        try assertPixel(.zero, of: retry, in: view, ChooserTheme.background)
        try assertPixel(CGPoint(x: 4, y: 24), of: retry, in: view, rgb(0x73aa99))
        XCTAssertGreaterThanOrEqual(retry.frame.height, 48)
        XCTAssertEqual(retry.accessibilityLabel, "Retry")

        XCTAssertFalse(cancel.isHidden)
        XCTAssertTrue(cancel.isEnabled)
        assertButton(cancel, color: rgb(0xffffff), bordered: true, traits)
        XCTAssertGreaterThanOrEqual(cancel.frame.height, 48)
        XCTAssertEqual(cancel.frame.minY - retry.frame.maxY, 12, accuracy: 1)

        XCTAssertEqual(heading.text, "Connecting")
        XCTAssertEqual(heading.font.fontName, expectedFont(20, .bold, traits).fontName)
        XCTAssertEqual(heading.font.pointSize, expectedFont(20, .bold, traits).pointSize, accuracy: 0.5)
        XCTAssertEqual(serverName.text, "127.0.0.1")
        XCTAssertEqual(serverName.font.fontName, expectedFont(16, .semibold, traits).fontName)
        assertColor(labelColor(serverName), ChooserTheme.text, traits)
        XCTAssertEqual(address.text, "http://127.0.0.1:19322/")
        XCTAssertEqual(address.font.fontName, expectedFont(16, .regular, traits).fontName)
        assertColor(labelColor(address), ChooserTheme.text, traits)
        XCTAssertEqual(status.text, "Waiting for Garcon...")
        XCTAssertTrue(urlField.superview?.isHidden == true)
        let logoFrame = logo.convert(logo.bounds, to: view)
        XCTAssertGreaterThanOrEqual(logoFrame.minY, view.safeAreaInsets.top)

        model.status = .failed("The server did not respond in time.")
        model.enterName("Office")
        chooser.model = model
        view.layoutIfNeeded()
        XCTAssertEqual(heading.text, "Connection not ready")
        XCTAssertEqual(serverName.text, "Office")
        XCTAssertEqual(status.text, "The server did not respond in time.")
        XCTAssertTrue(retry.isEnabled)
        XCTAssertFalse(retry.isHidden)
        XCTAssertEqual(retry.alpha, 1, accuracy: 0.001)

        model.enterURL("https://studio.example.test:8443/mount")
        model.enterName("")
        chooser.model = model
        view.layoutIfNeeded()
        XCTAssertEqual(serverName.text, "studio.example.test")
        XCTAssertEqual(address.text, "https://studio.example.test:8443/mount/")
    }

    @MainActor
    func testSavedServerRowsAndButtonStyling() throws {
        let mounted = try mountChooser(width: 402, height: 900)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let traits = view.traitCollection
        var model = ChooserModel()
        model.canDismiss = true
        model.update(lastURL: "http://127.0.0.1:19323/", recents: ["http://127.0.0.1:19323/", "http://127.0.0.1:19322/"],
                     names: ["http://127.0.0.1:19323/": "Office"])
        chooser.model = model
        view.layoutIfNeeded()

        let selects = viewsByID(UIButton.self, "server.recent", in: view)
        let removes = viewsByID(UIButton.self, "server.recent.remove", in: view)
        XCTAssertEqual(selects.count, 2)
        XCTAssertEqual(removes.count, 2)
        guard selects.count == 2, removes.count == 2 else { return }

        let named = selects[0], plain = selects[1]
        for select in selects {
            assertButton(select, color: rgb(0xffffff), bordered: true, traits)
            XCTAssertEqual(select.frame.width, 298, accuracy: 1)
        }
        for button in [named, plain, removes[0]] {
            try assertPixel(.zero, of: button, in: view, ChooserTheme.background)
            try assertPixel(CGPoint(x: 4, y: 24), of: button, in: view, ChooserTheme.field)
        }
        let namedTitle = try XCTUnwrap(named.titleLabel)
        XCTAssertEqual(namedTitle.text, "Office")
        XCTAssertEqual(labelFont(namedTitle).fontName, expectedFont(16, .semibold, traits).fontName)
        assertColor(labelColor(namedTitle), ChooserTheme.text, traits)
        let subtitle = try XCTUnwrap(named.subtitleLabel)
        XCTAssertEqual(subtitle.text, "http://127.0.0.1:19323/")
        XCTAssertEqual(labelFont(subtitle).fontName, expectedFont(13, .regular).fontName)
        assertColor(labelColor(subtitle), ChooserTheme.text, traits)

        XCTAssertEqual(removes[0].titleLabel?.text, "-")
        XCTAssertEqual(removes[0].accessibilityLabel, "Remove http://127.0.0.1:19323/ from recents")
        XCTAssertEqual(removes[1].accessibilityLabel, "Remove http://127.0.0.1:19322/ from recents")
        for remove in removes {
            assertButton(remove, color: rgb(0xffffff), bordered: true, traits)
            XCTAssertEqual(remove.frame.width, 48, accuracy: 0.5)
            XCTAssertGreaterThanOrEqual(remove.frame.height, 48)
            let removeTitle = try XCTUnwrap(remove.titleLabel)
            XCTAssertEqual(labelFont(removeTitle).fontName, expectedFont(16, .semibold, traits).fontName)
            assertColor(labelColor(removeTitle), ChooserTheme.text, traits)
        }
        XCTAssertEqual(removes[0].frame.minX - named.frame.maxX, 8, accuracy: 1)

        let add = try XCTUnwrap(viewByID(UIButton.self, "server.add", in: view))
        let cancel = try XCTUnwrap(viewByID(UIButton.self, "server.cancel", in: view))
        for button in [add, cancel] {
            assertButton(button, color: rgb(0xffffff), bordered: true, traits)
            try assertPixel(.zero, of: button, in: view, ChooserTheme.background)
            XCTAssertGreaterThanOrEqual(button.frame.height, 48)
            let buttonTitle = try XCTUnwrap(button.titleLabel)
            XCTAssertEqual(labelFont(buttonTitle).fontName, expectedFont(16, .semibold, traits).fontName)
            assertColor(labelColor(buttonTitle), ChooserTheme.text, traits)
        }
        let submit = try XCTUnwrap(viewByID(UIButton.self, "server.open", in: view))
        assertButton(submit, color: rgb(0x096b4b), bordered: false, traits)
        assertColor(labelColor(try XCTUnwrap(submit.titleLabel)), ChooserTheme.accentText, traits)
        assertColor(labelColor(try XCTUnwrap(submit.titleLabel)), rgb(0xffffff), traits)
        XCTAssertGreaterThanOrEqual(submit.frame.height, 48)
        XCTAssertFalse(cancel.isHidden)
        for (button, normal, pressed) in [(named, rgb(0xffffff), rgb(0xdedee0)), (add, rgb(0xffffff), rgb(0xdedee0)),
                                          (submit, rgb(0x096b4b), rgb(0x2e8166))] {
            button.isHighlighted = true
            try assertPixel(CGPoint(x: 4, y: 24), of: button, in: view, pressed, settlingFor: 2)
            button.isHighlighted = false
            try assertPixel(CGPoint(x: 4, y: 24), of: button, in: view, normal, settlingFor: 2)
        }

        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let nameField = try XCTUnwrap(viewByID(UITextField.self, "server.name", in: view))
        XCTAssertEqual(urlField.layer.cornerRadius, 6)
        XCTAssertEqual(urlField.layer.borderWidth, 1)
        assertBorder(urlField, ChooserTheme.border, traits)
        assertColor(urlField.backgroundColor, ChooserTheme.field, traits)
        XCTAssertEqual(urlField.font?.fontName, expectedFont(16, .regular, traits).fontName)
        XCTAssertEqual(urlField.frame.height, 48, accuracy: 0.5)
        let placeholderColor = urlField.attributedPlaceholder?.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? UIColor
        assertColor(placeholderColor, rgb(0xa9a9a9), traits)
        assertColor(placeholderColor, ChooserTheme.placeholder, traits)

        let urlLabel = try XCTUnwrap(viewByID(UILabel.self, "chooser.urlLabel", in: view))
        let nameLabel = try XCTUnwrap(viewByID(UILabel.self, "chooser.nameLabel", in: view))
        XCTAssertEqual(urlLabel.font.fontName, expectedFont(16, .regular, traits).fontName)
        XCTAssertEqual(nameLabel.font.fontName, expectedFont(16, .regular, traits).fontName)

        func frameInView(_ subview: UIView) -> CGRect { subview.convert(subview.bounds, to: view) }
        var https = model
        https.enterURL("https://example.test/")
        chooser.model = https
        view.layoutIfNeeded()
        XCTAssertEqual(frameInView(urlLabel).minY - frameInView(add).maxY, 20, accuracy: 1)
        XCTAssertEqual(frameInView(urlField).minY - frameInView(urlLabel).maxY, 8, accuracy: 1)
        XCTAssertEqual(frameInView(nameLabel).minY - frameInView(urlField).maxY, 16, accuracy: 1)
        XCTAssertEqual(frameInView(nameField).minY - frameInView(nameLabel).maxY, 8, accuracy: 1)
        XCTAssertEqual(frameInView(submit).minY - frameInView(nameField).maxY, 20, accuracy: 1)

        var http = https
        http.enterURL("http://example.test/")
        chooser.model = http
        view.layoutIfNeeded()
        let warning = try XCTUnwrap(viewByID(UILabel.self, "chooser.warning", in: view))
        XCTAssertFalse(warning.isHidden)
        XCTAssertEqual(labelFont(warning).pointSize, expectedFont(14, .regular, traits).pointSize, accuracy: 0.5)
        assertColor(labelColor(warning), ChooserTheme.danger, traits)
        let paragraph = warning.attributedText?.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
        let expectedLineHeight = UIFontMetrics(forTextStyle: .body).scaledValue(for: 21, compatibleWith: traits)
        XCTAssertEqual(paragraph?.minimumLineHeight ?? 0, expectedLineHeight, accuracy: 0.5)
        XCTAssertEqual(frameInView(warning).minY - frameInView(urlField).maxY, 8, accuracy: 1)
        XCTAssertEqual(frameInView(nameLabel).minY - frameInView(warning).maxY, 16, accuracy: 1)

        let shortHost = mounted.0
        shortHost.view.frame = CGRect(x: 0, y: 0, width: 874, height: 402)
        shortHost.view.layoutIfNeeded()
        chooser.view.layoutIfNeeded()
        view.layoutIfNeeded()
        var shortModel = ChooserModel()
        shortModel.enterURL("https://example.test/")
        chooser.model = shortModel
        view.layoutIfNeeded()
        XCTAssertEqual(frameInView(submit).minY - frameInView(nameField).maxY, 8, accuracy: 1)
        let headerLogo = try XCTUnwrap(viewByID(UIImageView.self, "chooser.logo", in: view))
        XCTAssertEqual(frameInView(add).minY - frameInView(headerLogo).maxY, 8, accuracy: 1)
    }

    @MainActor
    func testControlsInHierarchyAcrossStates() throws {
        let mounted = try mountChooser(width: 402, height: 1000)
        defer { cleanup(mounted) }
        let view = mounted.1.view!
        let stack = try XCTUnwrap(viewByID(UIStackView.self, "chooser.stack", in: view))
        let scroll = try XCTUnwrap(stack.superview as? UIScrollView)
        XCTAssertNotNil(view.window)

        let checkVisible = { (id: String, label: String?, file: StaticString, line: UInt) in
            guard let control = self.viewByID(UIView.self, id, in: view) else {
                XCTFail("Control \(id) missing from view tree", file: file, line: line)
                return
            }
            self.assertVisibleControl(control, id: id, label: label, root: view, stack: stack, scroll: scroll, file: file, line: line)
        }
        func checkRecentRows(_ expectedURLs: [String]) {
            let selects = self.viewsByID(UIButton.self, "server.recent", in: view)
            let removes = self.viewsByID(UIButton.self, "server.recent.remove", in: view)
            XCTAssertEqual(selects.count, expectedURLs.count)
            XCTAssertEqual(removes.count, expectedURLs.count)
            for select in selects {
                self.assertVisibleControl(select, id: "server.recent", label: nil, root: view, stack: stack, scroll: scroll)
                let text = select.accessibilityLabel ?? select.titleLabel?.text ?? ""
                XCTAssertFalse(text.isEmpty)
            }
            for remove in removes {
                self.assertVisibleControl(remove, id: "server.recent.remove", label: nil, root: view, stack: stack, scroll: scroll)
            }
            let actualLabels = Set(removes.map { $0.accessibilityLabel ?? "" })
            XCTAssertEqual(actualLabels, Set(expectedURLs.map { "Remove \($0) from recents" }))
        }

        let recents = ["https://one.example.test/", "https://two.example.test/"]
        let base = ChooserModel()
        var selection = base
        selection.canDismiss = true
        selection.update(lastURL: "https://one.example.test/", recents: recents, names: [recents[0]: "One"])
        mounted.1.model = selection
        view.layoutIfNeeded()
        XCTAssertEqual(stack.frame.width, 354, accuracy: 1)
        checkVisible("chooser.logo", nil, #filePath, #line)
        checkVisible("chooser.title", "Garcon", #filePath, #line)
        checkVisible("server.add", "Add Server", #filePath, #line)
        checkVisible("server.url", "Server URL", #filePath, #line)
        checkVisible("server.name", "Name (optional)", #filePath, #line)
        checkVisible("server.open", "Open server", #filePath, #line)
        checkVisible("server.cancel", "Cancel", #filePath, #line)
        checkRecentRows(recents)
        let retry = try XCTUnwrap(viewByID(UIButton.self, "server.retry", in: view))
        XCTAssertFalse(isShown(retry, under: view))

        var connecting = selection
        connecting.status = .connecting
        mounted.1.model = connecting
        view.layoutIfNeeded()
        XCTAssertEqual(stack.frame.width, 354, accuracy: 1)
        checkVisible("chooser.logo", nil, #filePath, #line)
        checkVisible("chooser.title", "Garcon", #filePath, #line)
        checkVisible("server.retry", "Retry", #filePath, #line)
        checkVisible("server.cancel", "Cancel", #filePath, #line)
        checkVisible("chooser.heading", "Connecting", #filePath, #line)
        checkVisible("chooser.serverName", "One", #filePath, #line)
        checkVisible("chooser.connectionURL", "https://one.example.test/", #filePath, #line)
        checkVisible("chooser.status", "Waiting for Garcon...", #filePath, #line)
        let submit = try XCTUnwrap(viewByID(UIButton.self, "server.open", in: view))
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        XCTAssertFalse(isShown(submit, under: view))
        XCTAssertFalse(isShown(urlField, under: view))

        var failed = connecting
        failed.status = .failed("The server did not respond in time.")
        mounted.1.model = failed
        view.layoutIfNeeded()
        XCTAssertEqual(stack.frame.width, 354, accuracy: 1)
        checkVisible("chooser.logo", nil, #filePath, #line)
        checkVisible("chooser.title", "Garcon", #filePath, #line)
        checkVisible("server.retry", "Retry", #filePath, #line)
        checkVisible("server.cancel", "Cancel", #filePath, #line)
        checkVisible("chooser.heading", "Connection not ready", #filePath, #line)
        checkVisible("chooser.serverName", "One", #filePath, #line)
        checkVisible("chooser.connectionURL", "https://one.example.test/", #filePath, #line)
        checkVisible("chooser.status", "The server did not respond in time.", #filePath, #line)
        XCTAssertFalse(isShown(submit, under: view))
        XCTAssertTrue(retry.isEnabled)

        var storage = selection
        storage.storageError = "Storage unavailable"
        mounted.1.model = storage
        view.layoutIfNeeded()
        XCTAssertEqual(stack.frame.width, 354, accuracy: 1)
        checkVisible("chooser.logo", nil, #filePath, #line)
        checkVisible("chooser.title", "Garcon", #filePath, #line)
        checkVisible("server.add", "Add Server", #filePath, #line)
        checkVisible("server.url", "Server URL", #filePath, #line)
        checkVisible("server.name", "Name (optional)", #filePath, #line)
        checkVisible("server.open", "Open server", #filePath, #line)
        checkVisible("server.retry", "Retry", #filePath, #line)
        checkVisible("server.cancel", "Cancel", #filePath, #line)
        checkVisible("chooser.error", "Storage unavailable", #filePath, #line)
        checkRecentRows(recents)
        XCTAssertFalse(submit.isEnabled)
        let addButton = try XCTUnwrap(viewByID(UIButton.self, "server.add", in: view))
        XCTAssertFalse(addButton.isEnabled)
        XCTAssertTrue(retry.isEnabled)
    }

    @MainActor
    private func assertVisibleControl(_ control: UIView, id: String, label: String?, root: UIView,
                                      stack: UIStackView, scroll: UIScrollView,
                                      file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(control.isDescendant(of: root), "\(id) not under root", file: file, line: line)
        XCTAssertTrue(control.window != nil && control.window === root.window, "\(id) not in window", file: file, line: line)
        XCTAssertTrue(isShown(control, under: root), "\(id) hidden", file: file, line: line)
        let inStack = control.convert(control.bounds, to: stack)
        let inContent = inStack.offsetBy(dx: stack.frame.minX, dy: stack.frame.minY)
        XCTAssertGreaterThan(inContent.width, 0, id, file: file, line: line)
        XCTAssertGreaterThan(inContent.height, 0, id, file: file, line: line)
        XCTAssertGreaterThanOrEqual(inContent.minX, -0.5, id, file: file, line: line)
        XCTAssertLessThanOrEqual(inContent.maxX, scroll.contentSize.width + 0.5, id, file: file, line: line)
        XCTAssertGreaterThanOrEqual(inContent.minY, -0.5, id, file: file, line: line)
        XCTAssertLessThanOrEqual(inContent.maxY, scroll.contentSize.height + 0.5, id, file: file, line: line)
        if let label {
            if let textLabel = control as? UILabel {
                XCTAssertEqual(textLabel.text, label, id, file: file, line: line)
            } else {
                XCTAssertEqual(control.accessibilityLabel, label, id, file: file, line: line)
            }
        }
    }

    @MainActor
    func testNarrowWidthKeepsRowsInBoundsAtLargestText() throws {
        let category = UIContentSizeCategory.accessibilityExtraExtraExtraLarge
        let mounted = try mountChooser(width: 320, height: 900, contentSizeCategory: category)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let stack = try XCTUnwrap(viewByID(UIStackView.self, "chooser.stack", in: view))
        XCTAssertEqual(view.traitCollection.preferredContentSizeCategory, category)
        let scaledHeight = UIFontMetrics(forTextStyle: .body).scaledValue(for: 48, compatibleWith: view.traitCollection)
        XCTAssertGreaterThan(scaledHeight, 72)

        let longPart = String(repeating: "longsegment", count: 12)
        let recents = (0..<4).map { "https://server\($0).\(longPart).example.test/\(longPart)" }
        var names: [String: String] = [:]
        for (index, server) in recents.enumerated() {
            names[server] = String(repeating: "SavedServerName\(index)", count: 4)
        }
        var model = ChooserModel()
        model.update(lastURL: nil, recents: recents, names: names)
        chooser.model = model
        mounted.0.view.layoutIfNeeded()
        view.layoutIfNeeded()

        XCTAssertEqual(stack.frame.width, 272, accuracy: 1)
        XCTAssertLessThanOrEqual(stack.frame.width, 272.5)
        let selects = viewsByID(UIButton.self, "server.recent", in: view)
        let removes = viewsByID(UIButton.self, "server.recent.remove", in: view)
        XCTAssertEqual(selects.count, 4)
        XCTAssertEqual(removes.count, 4)
        for (select, remove) in zip(selects, removes) {
            let selectFrame = select.convert(select.bounds, to: view)
            let removeFrame = remove.convert(remove.bounds, to: view)
            XCTAssertGreaterThan(selectFrame.width, 0)
            XCTAssertGreaterThan(removeFrame.width, 0)
            XCTAssertGreaterThanOrEqual(selectFrame.minX, -0.5)
            XCTAssertLessThanOrEqual(selectFrame.maxX, 320.5)
            XCTAssertGreaterThanOrEqual(removeFrame.minX, -0.5)
            XCTAssertLessThanOrEqual(removeFrame.maxX, 320.5)
            XCTAssertEqual(removeFrame.width, 48, accuracy: 0.5)
            XCTAssertEqual(removeFrame.minX - selectFrame.maxX, 8, accuracy: 1)
        }
        for id in ["server.add", "server.open"] {
            let button = try XCTUnwrap(viewByID(UIButton.self, id, in: view))
            let frame = button.convert(button.bounds, to: view)
            XCTAssertGreaterThanOrEqual(frame.minX, -0.5)
            XCTAssertLessThanOrEqual(frame.maxX, 320.5)
        }
    }

    @MainActor
    func testFormWidth354WithWarningAndLongURL() throws {
        let mounted = try mountChooser(width: 402, height: 900)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        var model = ChooserModel()
        let longHost = String(repeating: "longhost", count: 30)
        model.enterURL("http://\(longHost).example.test/\(String(repeating: "path", count: 30))")
        chooser.model = model
        view.layoutIfNeeded()

        let stack = try XCTUnwrap(viewByID(UIStackView.self, "chooser.stack", in: view))
        let warning = try XCTUnwrap(viewByID(UILabel.self, "chooser.warning", in: view))
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let submit = try XCTUnwrap(viewByID(UIButton.self, "server.open", in: view))
        XCTAssertTrue(model.warnHTTP)
        XCTAssertTrue(isShown(warning, under: view))
        XCTAssertEqual(stack.frame.width, 354, accuracy: 0.5)
        let stackInView = stack.convert(stack.bounds, to: view)
        XCTAssertEqual(stackInView.minX, 24, accuracy: 0.5)
        XCTAssertEqual(stackInView.maxX, 378, accuracy: 0.5)
        XCTAssertEqual(urlField.frame.width, 354, accuracy: 0.5)
        XCTAssertEqual(submit.frame.width, 354, accuracy: 0.5)
    }

    @MainActor
    func testFourNamedServersKeepFullRowHeightAndScroll() throws {
        let category = UIContentSizeCategory.accessibilityExtraExtraExtraLarge
        let mounted = try mountChooser(width: 402, height: 1000, contentSizeCategory: category)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let recents = ["https://alpha.example.test/mount", "https://beta.example.test/mount",
                       "https://gamma.example.test/mount", "https://delta.example.test/mount"]
        var model = ChooserModel()
        model.update(lastURL: nil, recents: recents,
                     names: [recents[0]: "Alpha", recents[1]: "Beta", recents[2]: "Gamma", recents[3]: "Delta"])
        chooser.model = model
        view.layoutIfNeeded()

        let list = try XCTUnwrap(viewByID(UIScrollView.self, "chooser.recentsList", in: view))
        XCTAssertTrue(isShown(list, under: view))
        XCTAssertEqual(list.frame.height, 320, accuracy: 1)
        XCTAssertGreaterThan(list.contentSize.height, list.bounds.height + 10)

        let selects = viewsByID(UIButton.self, "server.recent", in: view)
        XCTAssertEqual(selects.count, 4)
        let rows = selects.compactMap(\.superview)
        XCTAssertEqual(rows.count, 4)
        let actualHeights = rows.map(\.frame.height)
        let naturalHeights = rows.map {
            $0.systemLayoutSizeFitting(CGSize(width: $0.bounds.width, height: UIView.layoutFittingCompressedSize.height),
                                       withHorizontalFittingPriority: .required,
                                       verticalFittingPriority: .fittingSizeLevel).height
        }
        view.layoutIfNeeded()
        for (actual, natural) in zip(actualHeights, naturalHeights) {
            XCTAssertGreaterThan(actual, 80)
            XCTAssertEqual(actual, natural, accuracy: 2)
        }
        for select in selects {
            let titleLabel = try XCTUnwrap(select.titleLabel)
            let subtitleLabel = try XCTUnwrap(select.subtitleLabel)
            for label in [titleLabel, subtitleLabel] {
                let rect = label.convert(label.bounds, to: select)
                XCTAssertGreaterThan(rect.width, 0)
                XCTAssertGreaterThan(rect.height, 0)
                XCTAssertTrue(select.bounds.insetBy(dx: -0.5, dy: -0.5).contains(rect),
                              "label outside button: \(rect) vs \(select.bounds)")
                let needed = label.sizeThatFits(CGSize(width: label.frame.width,
                                                       height: CGFloat.greatestFiniteMagnitude)).height
                XCTAssertGreaterThanOrEqual(label.frame.height + 1, needed,
                                            "label height \(label.frame.height) below needed \(needed)")
            }
        }
    }

    @MainActor
    func testFocusRingStaysAroundFieldOnWarningAndResize() throws {
        let mounted = try mountChooser(width: 402, height: 900)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let nameField = try XCTUnwrap(viewByID(UITextField.self, "server.name", in: view))
        let ring = try XCTUnwrap(viewByID(UIView.self, "chooser.focusRing", in: view))
        let warning = try XCTUnwrap(viewByID(UILabel.self, "chooser.warning", in: view))

        urlField.becomeFirstResponder()
        view.layoutIfNeeded()
        assertRingAround(ring, urlField, in: view)

        nameField.becomeFirstResponder()
        view.layoutIfNeeded()
        XCTAssertTrue(nameField.isFirstResponder)
        assertRingAround(ring, nameField, in: view)

        var model = chooser.model
        model.enterURL("http://example.test/a-long-path-segment-for-width")
        chooser.model = model
        view.layoutIfNeeded()
        XCTAssertTrue(nameField.isFirstResponder)
        XCTAssertTrue(isShown(warning, under: view))
        assertRingAround(ring, nameField, in: view)

        model.enterURL("https://example.test/a-secure-path")
        chooser.model = model
        view.layoutIfNeeded()
        XCTAssertTrue(nameField.isFirstResponder)
        XCTAssertFalse(isShown(warning, under: view))
        assertRingAround(ring, nameField, in: view)

        urlField.becomeFirstResponder()
        view.layoutIfNeeded()
        XCTAssertTrue(urlField.isFirstResponder)
        assertRingAround(ring, urlField, in: view)

        mounted.0.view.frame = CGRect(x: 0, y: 0, width: 360, height: 700)
        mounted.0.view.layoutIfNeeded()
        view.layoutIfNeeded()
        assertRingAround(ring, urlField, in: view)

        mounted.0.view.frame = CGRect(x: 0, y: 0, width: 700, height: 380)
        mounted.0.view.layoutIfNeeded()
        view.layoutIfNeeded()
        assertRingAround(ring, urlField, in: view)
    }

    @MainActor
    func testRecentTapEndsEditingAndHidesRing() throws {
        let mounted = try mountChooser(width: 402, height: 900)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let recents = ["https://office.example.test/", "https://lab.example.test/"]
        var model = ChooserModel()
        model.update(lastURL: nil, recents: recents, names: [recents[0]: "Office"])
        chooser.model = model
        view.layoutIfNeeded()

        let add = try XCTUnwrap(viewByID(UIButton.self, "server.add", in: view))
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let nameField = try XCTUnwrap(viewByID(UITextField.self, "server.name", in: view))
        let ring = try XCTUnwrap(viewByID(UIView.self, "chooser.focusRing", in: view))
        let stack = try XCTUnwrap(viewByID(UIStackView.self, "chooser.stack", in: view))
        let scroll = try XCTUnwrap(stack.superview as? UIScrollView)

        add.sendActions(for: .touchUpInside)
        view.layoutIfNeeded()
        XCTAssertTrue(urlField.isFirstResponder)
        XCTAssertFalse(ring.isHidden)

        let select = try XCTUnwrap(viewsByID(UIButton.self, "server.recent", in: view).first)
        select.sendActions(for: .touchUpInside)
        view.layoutIfNeeded()

        XCTAssertFalse(urlField.isFirstResponder)
        XCTAssertFalse(nameField.isFirstResponder)
        XCTAssertTrue(ring.isHidden)
        XCTAssertEqual(urlField.text, recents[0])
        XCTAssertEqual(nameField.text, "Office")
        let target = urlField.convert(urlField.bounds, to: scroll)
        XCTAssertTrue(scroll.bounds.contains(target), "url \(target) not in visible \(scroll.bounds)")

        nameField.becomeFirstResponder()
        XCTAssertTrue(nameField.isFirstResponder)
        XCTAssertFalse(ring.isHidden)
        select.sendActions(for: .touchUpInside)
        XCTAssertFalse(nameField.isFirstResponder)
        XCTAssertTrue(ring.isHidden)
    }

    @MainActor
    func testRecentTapInShortLandscapeRevealsURLField() throws {
        let mounted = try mountChooser(width: 740, height: 360)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let recents = (0..<4).map { "https://saved\($0).example.test/" }
        var model = ChooserModel()
        model.update(lastURL: nil, recents: recents, names: [recents[0]: "Work"])
        chooser.model = model
        mounted.0.view.layoutIfNeeded()
        view.layoutIfNeeded()

        let nameField = try XCTUnwrap(viewByID(UITextField.self, "server.name", in: view))
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let stack = try XCTUnwrap(viewByID(UIStackView.self, "chooser.stack", in: view))
        let scroll = try XCTUnwrap(stack.superview as? UIScrollView)

        XCTAssertFalse(scroll.bounds.contains(urlField.convert(urlField.bounds, to: scroll)),
                       "expected URL initially out of view in short landscape")

        let selects = viewsByID(UIButton.self, "server.recent", in: view)
        XCTAssertEqual(selects.count, 4)
        let select = try XCTUnwrap(selects.first)
        select.sendActions(for: .touchUpInside)
        view.layoutIfNeeded()

        XCTAssertFalse(urlField.isFirstResponder)
        XCTAssertEqual(urlField.text, recents[0])
        XCTAssertEqual(nameField.text, "Work")
        let target = urlField.convert(urlField.bounds, to: scroll)
        XCTAssertTrue(scroll.bounds.contains(target), "url \(target) not in visible \(scroll.bounds)")
    }

    @MainActor
    func testStatusTextTopAlignmentAndContainerGrowth() throws {
        for width in [CGFloat(402), CGFloat(756)] {
            try assertStatusGeometry(width: width)
        }
    }

    @MainActor
    private func assertStatusGeometry(width: CGFloat) throws {
        let mounted = try mountChooser(width: width, height: 900)
        defer { cleanup(mounted) }
        var model = ChooserModel()
        model.enterURL("http://127.0.0.1:19322")
        model.status = .connecting
        mounted.1.model = model
        mounted.1.view.layoutIfNeeded()

        let view = mounted.1.view!
        let label = try XCTUnwrap(viewByID(UILabel.self, "chooser.status", in: view))
        let box = try XCTUnwrap(viewByID(UIView.self, "chooser.statusBox", in: view))
        let retry = try XCTUnwrap(viewByID(UIButton.self, "server.retry", in: view))
        XCTAssertEqual(label.accessibilityIdentifier, "chooser.status")
        XCTAssertTrue(isShown(label, under: view))
        XCTAssertEqual(box.frame.height, 48, accuracy: 1)
        let labelInBox = label.convert(label.bounds, to: box)
        XCTAssertEqual(labelInBox.minY, 0, accuracy: 0.5)
        XCTAssertLessThan(label.frame.height, box.frame.height)
        let labelCenterY = label.convert(label.bounds, to: view).midY
        let retryTopY = retry.convert(retry.bounds, to: view).minY
        XCTAssertEqual(retryTopY - labelCenterY, 64, accuracy: 2,
                       "width \(width): waiting text center to Retry distance")

        let oneLineHeight = box.frame.height
        var failed = model
        failed.status = .failed(String(repeating: "The server connection could not be established while waiting for a response. ", count: 8))
        mounted.1.model = failed
        view.layoutIfNeeded()
        XCTAssertTrue(isShown(label, under: view))
        XCTAssertGreaterThan(box.frame.height, oneLineHeight + 10)
        XCTAssertGreaterThan(label.frame.height, 48)
        XCTAssertEqual(label.frame.height, box.frame.height, accuracy: 1)
        XCTAssertEqual(label.convert(label.bounds, to: box).minY, 0, accuracy: 0.5)
    }

    @MainActor
    func testFocusRingAndDarkColors() throws {
        let mounted = try mountChooser(width: 402, height: 700)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let ring = try XCTUnwrap(viewByID(UIView.self, "chooser.focusRing", in: view))
        XCTAssertTrue(ring.isHidden)
        assertColor(urlField.tintColor, .systemBlue, view.traitCollection)
        assertColor(view.tintColor, ChooserTheme.accent, view.traitCollection)
        urlField.becomeFirstResponder()
        view.layoutIfNeeded()
        XCTAssertTrue(urlField.isFirstResponder)
        XCTAssertFalse(ring.isHidden)
        XCTAssertEqual(ring.layer.borderWidth, 3)
        assertBorder(ring, ChooserTheme.accent, view.traitCollection)
        assertRingAround(ring, urlField, in: view)
        let ringInSuper = ring.convert(ring.bounds, to: view)
        let fieldInSuper = urlField.convert(urlField.bounds, to: view)
        XCTAssertEqual(fieldInSuper.minX - (ringInSuper.minX + ring.layer.borderWidth), 3, accuracy: 0.5)
        view.endEditing(true)
        view.layoutIfNeeded()
        XCTAssertTrue(ring.isHidden)

        var model = chooser.model
        model.update(lastURL: "https://saved.example.test/",
                     recents: ["https://saved.example.test/", "https://other.example.test/"],
                     names: ["https://saved.example.test/": "Saved"])
        chooser.model = model
        urlField.becomeFirstResponder()
        view.layoutIfNeeded()
        XCTAssertFalse(ring.isHidden)
        let lightTraits = view.traitCollection
        let lightURLBorder = components(UIColor(cgColor: try XCTUnwrap(urlField.layer.borderColor)), lightTraits)
        let lightRingBorder = components(UIColor(cgColor: try XCTUnwrap(ring.layer.borderColor)), lightTraits)
        let initialSelect = try XCTUnwrap(viewsByID(UIButton.self, "server.recent", in: view).first)
        assertBorder(urlField, rgb(0xc5cbd2), lightTraits)
        assertBorder(ring, rgb(0x096b4b), lightTraits)
        assertButton(initialSelect, color: rgb(0xffffff), bordered: true, lightTraits)
        try assertPixel(CGPoint(x: 4, y: 24), of: initialSelect, in: view, rgb(0xffffff))

        chooser.overrideUserInterfaceStyle = .dark
        RunLoop.current.run(until: Date().addingTimeInterval(0.05))
        view.setNeedsLayout()
        view.layoutIfNeeded()

        XCTAssertEqual(view.traitCollection.userInterfaceStyle, .dark)
        let darkTraits = view.traitCollection
        XCTAssertFalse(ring.isHidden)
        assertRingAround(ring, urlField, in: view)
        assertBorder(urlField, ChooserTheme.border, darkTraits)
        assertBorder(urlField, rgb(0x50585e), darkTraits)
        assertBorder(ring, ChooserTheme.accent, darkTraits)
        assertBorder(ring, rgb(0x82d8b0), darkTraits)
        let darkURLBorder = components(UIColor(cgColor: try XCTUnwrap(urlField.layer.borderColor)), darkTraits)
        let darkRingBorder = components(UIColor(cgColor: try XCTUnwrap(ring.layer.borderColor)), darkTraits)
        XCTAssertNotEqual(darkURLBorder, lightURLBorder)
        XCTAssertNotEqual(darkRingBorder, lightRingBorder)
        let darkAdd = try XCTUnwrap(viewByID(UIButton.self, "server.add", in: view))
        assertButton(darkAdd, color: rgb(0x20262a), bordered: true, darkTraits)
        try assertPixel(CGPoint(x: 4, y: 24), of: darkAdd, in: view, rgb(0x20262a), settlingFor: 2)
        let darkSelects = viewsByID(UIButton.self, "server.recent", in: view)
        let darkRemoves = viewsByID(UIButton.self, "server.recent.remove", in: view)
        XCTAssertEqual(darkSelects.count, 2)
        XCTAssertEqual(darkRemoves.count, 2)
        for rowButton in darkSelects + darkRemoves {
            assertButton(rowButton, color: rgb(0x20262a), bordered: true, darkTraits)
            try assertPixel(CGPoint(x: 4, y: 24), of: rowButton, in: view, rgb(0x20262a), settlingFor: 2)
        }

        let dark = try mountChooser(width: 402, height: 700, style: .dark)
        defer { cleanup(dark) }
        let darkView = dark.1.view!
        let freshDarkTraits = UITraitCollection(userInterfaceStyle: .dark)
        let darkURL = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: darkView))
        let darkPlaceholder = darkURL.attributedPlaceholder?.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? UIColor
        assertColor(darkPlaceholder, rgb(0xa9a9a9), freshDarkTraits)
        assertColor(darkURL.textColor, ChooserTheme.text, freshDarkTraits)
        assertColor(darkURL.textColor, rgb(0xedf0f3), freshDarkTraits)
        assertBorder(darkURL, ChooserTheme.border, freshDarkTraits)
        assertBorder(darkURL, rgb(0x50585e), freshDarkTraits)
        let darkSubmit = try XCTUnwrap(viewByID(UIButton.self, "server.open", in: darkView))
        assertButton(darkSubmit, color: rgb(0x82d8b0), bordered: false, freshDarkTraits)
        assertColor(labelColor(try XCTUnwrap(darkSubmit.titleLabel)), ChooserTheme.accentText, freshDarkTraits)
        assertColor(labelColor(try XCTUnwrap(darkSubmit.titleLabel)), rgb(0x10271e), freshDarkTraits)
    }
}
