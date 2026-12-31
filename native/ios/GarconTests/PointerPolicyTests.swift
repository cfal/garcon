import XCTest
@testable import Garcon

final class PointerPolicyTests: XCTestCase {
    private func decode(_ text: String) throws -> PointerPolicy.Update {
        try JSONDecoder().decode(PointerPolicy.Update.self, from: Data(text.utf8))
    }

    func testFailOpenAndBounds() throws {
        var policy = PointerPolicy()
        let box = CGRect(x: 0, y: 0, width: 200, height: 100)
        func intercept(_ x: CGFloat, _ zoom: CGFloat = 1) -> Bool {
            policy.intercepts(CGPoint(x: x, y: 5), in: box, zoom: zoom, minimumZoom: 1)
        }
        XCTAssertFalse(intercept(5))
        policy.apply(try decode(#"{"type":"rects","rects":[[10,0,20,10],[0,0,0,5],[0,0,100,-2]]}"#))
        XCTAssertFalse(intercept(10))
        XCTAssertTrue(intercept(30))
        XCTAssertFalse(intercept(200))
        XCTAssertTrue(intercept(5, 1.005))
        XCTAssertFalse(intercept(5, 1.02))
        policy.apply(try decode(#"{"type":"rects","rects":null}"#))
        XCTAssertFalse(intercept(5))
        XCTAssertThrowsError(try decode(#"{"type":"rects"}"#))
    }

    func testRectLimitAndSuppression() throws {
        let rects = (0...64).map { [$0, 0, 1, 1] }
        let data = try JSONSerialization.data(withJSONObject: ["type": "rects", "rects": rects] as [String: Any])
        let update = try JSONDecoder().decode(PointerPolicy.Update.self, from: data)
        guard case .rectangles(let values) = update else { return XCTFail() }
        XCTAssertEqual(values?.count, 64)
        let long = try decode(#"{"type":"suppressMenu","durationMs":4000}"#)
        let short = try decode(#"{"type":"suppressMenu","durationMs":0}"#)
        guard case .suppress(1000) = long, case .suppress(1) = short else { return XCTFail() }
        var policy = PointerPolicy(clock: { 1 })
        policy.apply(long)
        XCTAssertTrue(policy.consumeSuppression())
        XCTAssertFalse(policy.consumeSuppression())
        policy.apply(short)
        policy.clearSuppression()
        XCTAssertFalse(policy.consumeSuppression())
    }
}
