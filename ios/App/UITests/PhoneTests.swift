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
