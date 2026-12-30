import XCTest

/// Drives the app like a thumb would; ios/test.sh checks what reached the fake Mac.
final class PhoneTests: XCTestCase {
    func testPhoneControls() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["MRC_HOST": "127.0.0.1", "MRC_PORT": "3399", "MRC_USER": "test", "MRC_PASSWORD": "test"]
        app.launch()
        let keyboard = app.buttons["keyboard"]
        XCTAssertTrue(keyboard.waitForExistence(timeout: 15))
        sleep(1)
        shot("portrait")

        let desktop = app.otherElements["desktop"]
        let middle = app.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
        middle.tap()
        desktop.twoFingerTap()
        middle.press(forDuration: 0.6, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.7, dy: 0.4)))
        desktop.pinch(withScale: 0.4, velocity: -2)
        shot("pinched-out")

        sleep(4) // the fake Mac copies "copied" by then; what it had when we connected is left alone
        app.buttons["menu"].tap()
        app.buttons["Type Phone Clipboard"].tap()
        sleep(1)

        keyboard.tap()
        sleep(1)
        shot("keyboard")
        app.typeText("Hi好\n")
        app.typeText(XCUIKeyboardKey.delete.rawValue)
        keyboard.tap()

        XCUIDevice.shared.orientation = .landscapeLeft
        sleep(1)
        shot("landscape")

        app.buttons["menu"].tap()
        shot("menu")
        app.buttons["Mission Control"].tap() // test.sh restarts the fake Mac when it sees this

        XCTAssertTrue(app.staticTexts["Reconnecting…"].waitForExistence(timeout: 15))
        XCTAssertTrue(keyboard.waitForExistence(timeout: 20))
        sleep(1)
        shot("reconnected")
        XCUIDevice.shared.orientation = .portrait
        sleep(1)
        multiTouch(app)

        app.buttons["menu"].tap()
        app.buttons["Spotlight"].tap() // test.sh puts a different Mac at this address
        let trust = app.buttons["Trust It and Connect"]
        XCTAssertTrue(trust.waitForExistence(timeout: 20))
        shot("changed")
        sleep(2)
        trust.tap()
        XCTAssertTrue(keyboard.waitForExistence(timeout: 15))
    }

    func testMacList() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-macs", "none", "-saved", "none"] // an empty list, whatever earlier runs left
        app.launch()
        app.buttons["add"].tap()
        for (field, text) in [("Name (optional)", "Closed port"), ("Address (192.168.1.10 or 100.x.x.x)", "127.0.0.1"),
                              ("Port", "\u{8}\u{8}\u{8}\u{8}1"), ("User name", "test")] {
            app.textFields[field].tap()
            app.textFields[field].typeText(text)
        }
        XCTAssertFalse(app.buttons["Save"].isEnabled)
        app.secureTextFields["Password"].tap()
        app.secureTextFields["Password"].typeText("secret")
        save(app)

        let row = app.staticTexts["Closed port"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.tap() // the password comes from the Keychain
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS[c] 'Closed port: disconnected'")).firstMatch.waitForExistence(timeout: 15))
        shot("list")

        app.buttons["Edit Closed port"].tap()
        app.textFields["Closed port"].tap()
        app.textFields["Closed port"].typeText(" 2")
        shot("editor")
        save(app)
        XCTAssertTrue(app.staticTexts["Closed port 2"].waitForExistence(timeout: 5))
        app.terminate()
        app.launchArguments = []
        app.launch()
        delete(app, "Closed port 2")
    }

    /// The one Mac that earlier versions of the app stored.
    func testOldMacIsKept() {
        let old = Data(#"{"host":"old.local","port":"3389","user":"test"}"#.utf8).map { String(format: "%02x", $0) }.joined()
        let app = XCUIApplication()
        app.launchArguments = ["-saved", "<\(old)>", "-macs", "none"]
        app.launch()
        delete(app, "old.local")
    }

    private func save(_ app: XCUIApplication) {
        app.buttons["Save"].tap()
        let offer = app.buttons["Not Now"] // iOS offers to put the password in its Passwords app
        guard offer.waitForExistence(timeout: 4) else { return }
        offer.tap()
        sleep(1) // it swallows taps while it goes away
    }

    private func delete(_ app: XCUIApplication, _ mac: String) {
        let row = app.staticTexts[mac]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["Delete"].tap()
        XCTAssertTrue(row.waitForNonExistence(timeout: 5))
    }

    /// Two- and three-finger slides, with fingers landing together and one after another.
    private func multiTouch(_ app: XCUIApplication) {
        for stagger in [0, 0.02, 0.06] {
            for by in [CGVector(dx: 0, dy: -200), CGVector(dx: 0, dy: 200), CGVector(dx: -120, dy: 0), CGVector(dx: 120, dy: 0)] {
                MultiTouchSlide(3, CGPoint(x: 140, y: 450), by, stagger, 0.15)
                MultiTouchSlide(2, CGPoint(x: 140, y: 450), by, stagger, 0.4)
                XCTAssertEqual(app.state, .runningForeground, "crashed: \(by) stagger \(stagger)")
            }
        }
        XCTAssertTrue(app.buttons["keyboard"].exists)
    }

    private func shot(_ name: String) {
        let a = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        a.name = name
        a.lifetime = .keepAlways
        add(a)
    }
}
