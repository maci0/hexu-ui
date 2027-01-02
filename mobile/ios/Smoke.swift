import XCTest

final class Smoke: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() {
        continueAfterFailure = false
    }

    func testNativeConnectionFormHandsOffToHexu() {
        app.launchArguments = ["-endpoint", "ws://127.0.0.1:17677/ws"]
        app.launch()
        let connect = app.buttons["Connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 12))
        connect.tap()
        XCTAssertTrue(connect.waitForNonExistence(timeout: 5))
    }

    func testClearAndEnterAddress() {
        app.launchArguments = ["-endpoint", "ws://127.0.0.1:17677/ws"]
        app.launch()
        let clear = app.buttons["Clear address"]
        XCTAssertTrue(clear.waitForExistence(timeout: 12))
        let warning = app.staticTexts["Unencrypted connection. Use wss:// outside a trusted network."]
        XCTAssertTrue(warning.waitForExistence(timeout: 3))
        clear.tap()
        XCTAssertFalse(app.buttons["Connect"].isEnabled)
        XCTAssertFalse(warning.exists)
        let field = app.textFields.firstMatch
        field.typeText("wss://example.org/ws\n")
        let password = app.secureTextFields.firstMatch
        password.typeText("test")
        XCTAssertTrue(app.buttons["Connect"].isEnabled)
        XCTAssertFalse(warning.exists)
        XCTAssertEqual(field.value as? String, "wss://example.org/ws")
    }

    func testInvalidPairingLinkStaysInTheForm() {
        app.launchArguments = ["-endpoint", "https://hexu.ai/#offer=invalid"]
        app.launch()
        let connect = app.buttons["Connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 12))
        connect.tap()
        XCTAssertTrue(
            app.staticTexts["Enter a WebSocket URL or a valid pairing link."]
                .waitForExistence(timeout: 5)
        )
    }

    func testTogglePasswordVisibilityAndClose() {
        app.launchArguments = ["-endpoint", "ws://127.0.0.1:17677/ws"]
        app.launch()
        let showPassword = app.buttons["Show password"]
        XCTAssertTrue(showPassword.waitForExistence(timeout: 12))
        showPassword.tap()
        XCTAssertTrue(app.buttons["Hide password"].waitForExistence(timeout: 3))
        let close = app.buttons["Close"]
        XCTAssertTrue(close.exists)
        close.tap()
        XCTAssertTrue(close.waitForNonExistence(timeout: 5))
    }
}
