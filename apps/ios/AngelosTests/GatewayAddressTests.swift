import XCTest
@testable import Angelos

final class GatewayAddressTests: XCTestCase {
    func testParseAddress() {
        let examples: [(input: String, secure: Bool?, hostPort: String, path: String)] = [
            ("home.example.com", nil, "home.example.com", "/api/ws"),
            ("home.example.com:8642", nil, "home.example.com:8642", "/api/ws"),
            ("wss://host/api/ws", true, "host", "/api/ws"),
            ("https://host", true, "host", "/api/ws"),
            ("ws://192.168.1.5:8642/", false, "192.168.1.5:8642", "/api/ws"),
            ("http://nas.local/api/ws?token=abc", false, "nas.local", "/api/ws?token=abc"),
            ("host/custom/ws", nil, "host", "/custom/ws"),
            (" \n", nil, "", "/api/ws"),
            ("  WSS://[::1]:8642/?token=abc  ", true, "[::1]:8642", "/api/ws?token=abc"),
            ("https://host?token=abc", true, "host", "/api/ws?token=abc"),
            ("host/custom/ws?redirect=https://example.com", nil, "host", "/custom/ws?redirect=https://example.com"),
        ]
        for example in examples {
            let expected = GatewayAddress(secure: example.secure, hostPort: example.hostPort, path: example.path)
            XCTAssertEqual(GatewayAddress.parseAddress(example.input), expected, example.input)
        }
    }

    func testRejectsUnsupportedSchemesAndUserInfo() {
        XCTAssertNil(GatewayAddress.parseAddress("ftp://host"))
        XCTAssertNil(GatewayAddress.parseAddress("wss://user:pw@host"))
        XCTAssertNil(GatewayAddress.parseAddress("user@host"))
    }

    func testNormalizesEditedAPIPath() {
        XCTAssertEqual(GatewayAddress.normalizedPath(""), "/api/ws")
        XCTAssertEqual(GatewayAddress.normalizedPath("custom/ws?token=abc"), "/custom/ws?token=abc")
        XCTAssertEqual(GatewayAddress.normalizedPath("?token=abc"), "/api/ws?token=abc")
    }

    func testDefaultSecure() {
        let examples: [(hostPort: String, secure: Bool)] = [
            ("home.example.com", true),
            ("nas.local", false),
            ("nas", false),
            ("localhost", false),
            ("192.168.1.5:8642", false),
            ("10.0.0.2", false),
            ("172.20.1.1", false),
            ("172.32.0.1", true),
            ("100.101.102.103", false),
            ("8.8.8.8", true),
            ("[::1]:8642", false),
            ("[2001:db8::1]", true),
            ("NAS.LAN:8642", false),
            ("nas.home.arpa", false),
            ("127.1.2.3", false),
            ("169.254.1.2", false),
            ("100.63.255.255", true),
            ("100.128.0.0", true),
            ("::1", false),
            ("[0:0:0:0:0:0:0:1]:8642", false),
            ("[fc00::1]", false),
            ("[fd00::1]:8642", false),
            ("[fe80::1]", false),
            ("[febf::1]", false),
            ("[fec0::1]", true),
        ]
        for example in examples {
            XCTAssertEqual(GatewayAddress.defaultSecure(example.hostPort), example.secure, example.hostPort)
        }
    }

    func testCompose() {
        XCTAssertEqual(
            GatewayAddress.compose(secure: true, hostPort: "home.example.com", path: "/api/ws"),
            "wss://home.example.com/api/ws"
        )
        XCTAssertEqual(
            GatewayAddress.compose(secure: false, hostPort: "192.168.1.5:8642", path: "/api/ws"),
            "ws://192.168.1.5:8642/api/ws"
        )
    }
}
