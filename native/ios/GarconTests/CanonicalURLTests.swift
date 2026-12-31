import XCTest
@testable import Garcon

final class CanonicalURLTests: XCTestCase {
    func testTypedInputAndEngineSerialization() throws {
        for input in ["HTTPS://EXAMPLE.test:443", "https://example.test", "https://example.test:443/"] {
            XCTAssertNil(CanonicalURL.parse(input))
            XCTAssertEqual(try Deployment.parse(input).url.text, "https://example.test/")
        }
        let url = try XCTUnwrap(CanonicalURL.parse("https://example.test:8080/a?b=c#d"))
        XCTAssertEqual(url.origin, "https://example.test:8080")
        XCTAssertEqual(url.query, "b=c")
        XCTAssertEqual(url.fragment, "d")
        for input in ["https://example.test:080/", "https://example.test:0/"] {
            XCTAssertThrowsError(try Deployment.parse(input), input) { error in
                XCTAssertEqual(error as? PolicyError, .incomplete, input)
            }
        }
        XCTAssertEqual(try Deployment.parse("http://example.test:80").url.text, "http://example.test/")
    }

    func testIPv6CompressionAndEmbeddedIPv4() throws {
        for (raw, expected) in [
            ("0:0:0:0:0:0:0:0", "::"), ("1:0:0:2:0:0:3:4", "1::2:0:0:3:4"),
            ("1:2:3:4:5:6:0:8", "1:2:3:4:5:6:0:8"), ("::ffff:192.0.2.1", "::ffff:c000:201"),
            ("2001:DB8:0:0:0:0:0:0", "2001:db8::")
        ] {
            let url = try Deployment.parse("http://[\(raw)]/").url
            XCTAssertEqual(url.hostText, "[\(expected)]")
            XCTAssertEqual(CanonicalURL.parse(url.text), url)
        }
        for raw in ["1::2::3", ":::1", "1:2:3", "1:2:3:4:5:6:7:8::", "::ffff:127.01.2.3"] {
            XCTAssertThrowsError(try Deployment.parse("https://[\(raw)]/"))
        }
    }

    func testAmbiguousEngineURLs() {
        for raw in ["127.1/", "127.0.00.1/", "0x7f000001/", "a:080/", "bücher.example/", "a/%2e./",
                    "a/.%2E/", "a/../", "a/?q='", "a\\@evil.test/", "a?x=/", "a/#bad`fragment"] {
            XCTAssertNil(CanonicalURL.parse("https://" + raw), raw)
        }
    }
}
