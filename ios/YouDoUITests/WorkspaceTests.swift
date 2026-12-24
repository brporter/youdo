import XCTest

final class WorkspaceTests: XCTestCase {
    @MainActor
    private func openLists(_ app: XCUIApplication) {
        let bars = app.navigationBars
        if !bars["Lists"].exists {
            // Toolbar order differs across iOS releases.
            let back = app.buttons["BackButton"]
            XCTAssertTrue(back.waitForExistence(timeout: 10))
            back.tap()
        }
        XCTAssertTrue(bars["Lists"].waitForExistence(timeout: 10))
    }

    @MainActor
    func testGuestAccountControls() {
        let app = XCUIApplication()
        app.launchArguments = ["-YouDoUITestStore", UUID().uuidString]
        app.launch()
        let start = app.buttons["Use on this device"]
        XCTAssertTrue(start.waitForExistence(timeout: 10))
        let sync = app.buttons["Sign-in for cross-device syncing"]
        XCTAssertTrue(sync.exists)
        XCTAssertEqual(start.frame.width, sync.frame.width, accuracy: 1)
        XCTAssertEqual(start.frame.height, sync.frame.height, accuracy: 1)
        XCTAssertEqual(start.frame.midX, sync.frame.midX, accuracy: 1)

        let explanation = NSPredicate(format: "label CONTAINS %@", "Signing in lets you access your lists from the app and the web!")
        XCTAssertTrue(app.staticTexts.matching(explanation).firstMatch.exists)

        let bars = app.navigationBars
        sync.tap()
        XCTAssertTrue(bars["Sign in"].waitForExistence(timeout: 5))
        bars.buttons["Cancel"].tap()
        XCTAssertTrue(bars["Sign in"].waitForNonExistence(timeout: 5))

        start.tap()
        let signIn = bars.buttons["Sign in"]
        // On iPhone Duo, settings appears in a side toolbar.
        let settings = app.buttons["Data settings"]

        XCTAssertTrue(bars["Today"].waitForExistence(timeout: 10))
        guard signIn.exists else { return XCTFail("Missing sign-in action on Today") }
        XCTAssertFalse(settings.exists)
        signIn.tap()
        XCTAssertTrue(bars["Sign in"].waitForExistence(timeout: 5))
        bars.buttons["Cancel"].tap()
        bars.buttons["Suggestions"].tap()
        XCTAssertTrue(bars["Suggestions"].waitForExistence(timeout: 5))
        XCTAssertTrue(signIn.exists)
        bars.buttons["Done"].tap()
        openLists(app)
        XCTAssertTrue(signIn.exists)
        XCTAssertTrue(settings.waitForExistence(timeout: 5))
        settings.tap()
        XCTAssertTrue(bars["Data settings"].waitForExistence(timeout: 5))
        XCTAssertTrue(signIn.exists)
        XCTAssertFalse(app.buttons["Sign out"].exists)
        bars.buttons["Done"].tap()
        app.buttons["Inbox"].tap()
        XCTAssertTrue(bars["Inbox"].waitForExistence(timeout: 5))
        XCTAssertTrue(signIn.exists)
        XCTAssertFalse(settings.exists)
    }

    @MainActor
    func testInboxRelaunch() {
        let app = XCUIApplication()
        app.launchArguments = ["-YouDoUITestStore", UUID().uuidString]
        app.launch()
        let start = app.buttons["Use on this device"]
        XCTAssertTrue(start.waitForExistence(timeout: 10))
        start.tap()
        let title = "Coffee \(UUID().uuidString.prefix(8))"
        let field = app.textFields["Add a task"]
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        field.typeText(title)
        app.buttons["Add task"].tap()
        XCTAssertTrue(app.buttons[title].waitForExistence(timeout: 5))
        app.terminate()
        app.launch()
        XCTAssertTrue(app.buttons[title].waitForExistence(timeout: 10))
        openLists(app)
        app.buttons["Inbox"].tap()
        XCTAssertTrue(app.navigationBars["Inbox"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons[title].waitForExistence(timeout: 5))
        XCTAssertEqual(app.buttons.matching(identifier: title).count, 1)
        app.buttons[title].tap()
        XCTAssertTrue(app.navigationBars["Task details"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.navigationBars.buttons["Sign in"].exists)
    }

    @MainActor
    func testListRelaunch() {
        let app = XCUIApplication()
        app.launchArguments = ["-YouDoUITestStore", UUID().uuidString]
        app.launch()
        let start = app.buttons["Use on this device"]
        XCTAssertTrue(start.waitForExistence(timeout: 10))
        start.tap()
        XCTAssertTrue(app.navigationBars["Today"].waitForExistence(timeout: 10))
        openLists(app)
        app.buttons["Inbox"].tap()
        XCTAssertTrue(app.navigationBars["Inbox"].waitForExistence(timeout: 5))

        app.terminate()
        app.launch()
        XCTAssertTrue(app.navigationBars["Inbox"].waitForExistence(timeout: 10))
    }
}
