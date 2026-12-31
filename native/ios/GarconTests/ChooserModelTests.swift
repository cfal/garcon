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
    private func mountChooser(width: CGFloat, height: CGFloat,
                              style: UIUserInterfaceStyle = .light) throws -> (UIViewController, ChooserViewController) {
        let window = try keyWindow()
        let host = UIViewController()
        host.view.frame = CGRect(x: 0, y: 0, width: width, height: height)
        window.addSubview(host.view)
        let chooser = ChooserViewController()
        chooser.overrideUserInterfaceStyle = style
        host.addChild(chooser)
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

    private func expectedFont(_ size: CGFloat, _ weight: UIFont.Weight) -> UIFont {
        UIFontMetrics(forTextStyle: .body).scaledFont(for: .systemFont(ofSize: size, weight: weight))
    }

    private func rgb(_ hex: Int) -> UIColor {
        UIColor(red: CGFloat(hex >> 16) / 255, green: CGFloat((hex >> 8) & 255) / 255,
                blue: CGFloat(hex & 255) / 255, alpha: 1)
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
        XCTAssertEqual(garcon.font.fontName, expectedFont(24, .semibold).fontName)
        XCTAssertEqual(garcon.font.pointSize, expectedFont(24, .semibold).pointSize, accuracy: 0.5)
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
        assertColor(retry.backgroundColor, rgb(0x096b4b), traits)
        assertColor(retry.backgroundColor, ChooserTheme.accent, traits)
        XCTAssertEqual(retry.layer.cornerRadius, 6)
        XCTAssertGreaterThanOrEqual(retry.frame.height, 48)
        XCTAssertEqual(retry.accessibilityLabel, "Retry")

        XCTAssertFalse(cancel.isHidden)
        XCTAssertTrue(cancel.isEnabled)
        XCTAssertEqual(cancel.layer.borderWidth, 1)
        assertBorder(cancel, ChooserTheme.border, traits)
        assertColor(cancel.backgroundColor, ChooserTheme.field, traits)
        XCTAssertEqual(cancel.layer.cornerRadius, 6)
        XCTAssertGreaterThanOrEqual(cancel.frame.height, 48)
        XCTAssertEqual(cancel.frame.minY - retry.frame.maxY, 12, accuracy: 1)

        XCTAssertEqual(heading.text, "Connecting")
        XCTAssertEqual(heading.font.fontName, expectedFont(20, .semibold).fontName)
        XCTAssertEqual(heading.font.pointSize, expectedFont(20, .semibold).pointSize, accuracy: 0.5)
        XCTAssertEqual(serverName.text, "127.0.0.1")
        XCTAssertEqual(serverName.font.fontName, expectedFont(16, .semibold).fontName)
        assertColor(labelColor(serverName), ChooserTheme.text, traits)
        XCTAssertEqual(address.text, "http://127.0.0.1:19322/")
        XCTAssertEqual(address.font.fontName, expectedFont(16, .regular).fontName)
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
        XCTAssertEqual(address.text, "https://studio.example.test:8443/mount")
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
        XCTAssertEqual(named.layer.borderWidth, 1)
        XCTAssertEqual(named.layer.cornerRadius, 6)
        assertBorder(named, ChooserTheme.border, traits)
        assertColor(named.backgroundColor, ChooserTheme.field, traits)
        assertBorder(plain, ChooserTheme.border, traits)
        let namedTitle = try XCTUnwrap(named.titleLabel)
        XCTAssertEqual(namedTitle.text, "Office")
        XCTAssertEqual(labelFont(namedTitle).fontName, expectedFont(16, .semibold).fontName)
        assertColor(labelColor(namedTitle), ChooserTheme.text, traits)
        let subtitle = try XCTUnwrap(named.subtitleLabel)
        XCTAssertEqual(subtitle.text, "http://127.0.0.1:19323/")
        XCTAssertEqual(labelFont(subtitle).fontName, expectedFont(13, .regular).fontName)
        assertColor(labelColor(subtitle), ChooserTheme.text, traits)

        XCTAssertEqual(removes[0].titleLabel?.text, "-")
        XCTAssertEqual(removes[0].accessibilityLabel, "Remove http://127.0.0.1:19323/ from recents")
        XCTAssertEqual(removes[1].accessibilityLabel, "Remove http://127.0.0.1:19322/ from recents")
        for remove in removes {
            XCTAssertEqual(remove.layer.borderWidth, 1)
            XCTAssertEqual(remove.layer.cornerRadius, 6)
            assertBorder(remove, ChooserTheme.border, traits)
            assertColor(remove.backgroundColor, ChooserTheme.field, traits)
            XCTAssertEqual(remove.frame.width, 48, accuracy: 0.5)
            XCTAssertGreaterThanOrEqual(remove.frame.height, 48)
            let removeTitle = try XCTUnwrap(remove.titleLabel)
            XCTAssertEqual(labelFont(removeTitle).fontName, expectedFont(16, .semibold).fontName)
            assertColor(labelColor(removeTitle), ChooserTheme.text, traits)
        }
        XCTAssertEqual(removes[0].frame.minX - named.frame.maxX, 8, accuracy: 1)

        let add = try XCTUnwrap(viewByID(UIButton.self, "server.add", in: view))
        let cancel = try XCTUnwrap(viewByID(UIButton.self, "server.cancel", in: view))
        for button in [add, cancel] {
            XCTAssertEqual(button.layer.borderWidth, 1)
            XCTAssertEqual(button.layer.cornerRadius, 6)
            assertBorder(button, ChooserTheme.border, traits)
            assertColor(button.backgroundColor, ChooserTheme.field, traits)
            XCTAssertGreaterThanOrEqual(button.frame.height, 48)
            let buttonTitle = try XCTUnwrap(button.titleLabel)
            XCTAssertEqual(labelFont(buttonTitle).fontName, expectedFont(16, .semibold).fontName)
            assertColor(labelColor(buttonTitle), ChooserTheme.text, traits)
        }
        let submit = try XCTUnwrap(viewByID(UIButton.self, "server.open", in: view))
        assertColor(submit.backgroundColor, ChooserTheme.accent, traits)
        assertColor(labelColor(try XCTUnwrap(submit.titleLabel)), ChooserTheme.accentText, traits)
        assertColor(labelColor(try XCTUnwrap(submit.titleLabel)), rgb(0xffffff), traits)
        XCTAssertEqual(submit.layer.cornerRadius, 6)
        XCTAssertEqual(submit.layer.borderWidth, 0)
        XCTAssertGreaterThanOrEqual(submit.frame.height, 48)
        XCTAssertFalse(cancel.isHidden)

        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let nameField = try XCTUnwrap(viewByID(UITextField.self, "server.name", in: view))
        XCTAssertEqual(urlField.layer.cornerRadius, 6)
        XCTAssertEqual(urlField.layer.borderWidth, 1)
        assertBorder(urlField, ChooserTheme.border, traits)
        assertColor(urlField.backgroundColor, ChooserTheme.field, traits)
        XCTAssertEqual(urlField.font?.fontName, expectedFont(16, .regular).fontName)
        XCTAssertEqual(urlField.frame.height, 48, accuracy: 0.5)
        let placeholderColor = urlField.attributedPlaceholder?.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? UIColor
        assertColor(placeholderColor, rgb(0xa9a9a9), traits)
        assertColor(placeholderColor, ChooserTheme.placeholder, traits)

        let urlLabel = try XCTUnwrap(viewByID(UILabel.self, "chooser.urlLabel", in: view))
        let nameLabel = try XCTUnwrap(viewByID(UILabel.self, "chooser.nameLabel", in: view))
        XCTAssertEqual(urlLabel.font.fontName, expectedFont(16, .regular).fontName)
        XCTAssertEqual(nameLabel.font.fontName, expectedFont(16, .regular).fontName)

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
        XCTAssertEqual(labelFont(warning).pointSize, expectedFont(14, .regular).pointSize, accuracy: 0.5)
        assertColor(labelColor(warning), ChooserTheme.danger, traits)
        let paragraph = warning.attributedText?.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
        XCTAssertEqual(paragraph?.minimumLineHeight ?? 0, UIFontMetrics(forTextStyle: .body).scaledValue(for: 21), accuracy: 0.5)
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
    func testFocusRingAndDarkColors() throws {
        let mounted = try mountChooser(width: 402, height: 700)
        defer { cleanup(mounted) }
        let chooser = mounted.1
        let view = chooser.view!
        let urlField = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: view))
        let ring = try XCTUnwrap(viewByID(UIView.self, "chooser.focusRing", in: view))
        XCTAssertTrue(ring.isHidden)
        urlField.becomeFirstResponder()
        view.layoutIfNeeded()
        XCTAssertTrue(urlField.isFirstResponder)
        XCTAssertFalse(ring.isHidden)
        XCTAssertEqual(ring.layer.borderWidth, 3)
        assertBorder(ring, ChooserTheme.accent, view.traitCollection)
        let ringInSuper = ring.convert(ring.bounds, to: view)
        let fieldInSuper = urlField.convert(urlField.bounds, to: view)
        XCTAssertEqual(fieldInSuper.minX - (ringInSuper.minX + ring.layer.borderWidth), 3, accuracy: 0.5)
        view.endEditing(true)
        view.layoutIfNeeded()
        XCTAssertTrue(ring.isHidden)

        let dark = try mountChooser(width: 402, height: 700, style: .dark)
        defer { cleanup(dark) }
        let darkView = dark.1.view!
        let darkTraits = UITraitCollection(userInterfaceStyle: .dark)
        let darkURL = try XCTUnwrap(viewByID(UITextField.self, "server.url", in: darkView))
        let darkPlaceholder = darkURL.attributedPlaceholder?.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? UIColor
        assertColor(darkPlaceholder, rgb(0xa9a9a9), darkTraits)
        assertColor(darkURL.textColor, ChooserTheme.text, darkTraits)
        assertColor(darkURL.textColor, rgb(0xedf0f3), darkTraits)
        assertBorder(darkURL, ChooserTheme.border, darkTraits)
        assertBorder(darkURL, rgb(0x50585e), darkTraits)
        let darkSubmit = try XCTUnwrap(viewByID(UIButton.self, "server.open", in: darkView))
        assertColor(darkSubmit.backgroundColor, ChooserTheme.accent, darkTraits)
        assertColor(darkSubmit.backgroundColor, rgb(0x82d8b0), darkTraits)
        assertColor(labelColor(try XCTUnwrap(darkSubmit.titleLabel)), ChooserTheme.accentText, darkTraits)
        assertColor(labelColor(try XCTUnwrap(darkSubmit.titleLabel)), rgb(0x10271e), darkTraits)
    }
}
