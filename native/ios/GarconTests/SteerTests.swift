import UIKit
import XCTest
@testable import Garcon

final class SteerTests: XCTestCase {
    @MainActor
    func testOnlyControlReturn() async {
        for code in [UIKeyboardHIDUsage.keyboardReturnOrEnter, .keypadEnter] {
            XCTAssertTrue(GarconWindow.steerKey(code, modifiers: .control))
            for flags: UIKeyModifierFlags in [[], .shift, [.shift, .control], [.alternate, .control], [.command, .control]] {
                XCTAssertFalse(GarconWindow.steerKey(code, modifiers: flags))
            }
        }
        XCTAssertFalse(GarconWindow.steerKey(.keyboardSpacebar, modifiers: .control))
    }

    @MainActor
    func testSecondaryButtons() async {
        XCTAssertTrue(GarconWindow.secondary(.secondary, modifiers: []))
        XCTAssertTrue(GarconWindow.secondary(.primary, modifiers: [.control, .shift]))
        XCTAssertFalse(GarconWindow.secondary(.primary, modifiers: []))
        XCTAssertFalse(GarconWindow.secondary(.primary, modifiers: [.control, .command]))
        XCTAssertFalse(GarconWindow.secondary(.primary, modifiers: [.control, .alternate]))
    }
}
