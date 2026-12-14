import XCTest

final class WorkspaceTests: XCTestCase {
    @MainActor
    func testCaptureSurvivesRelaunchAndAppearsInInbox() {
        let app = XCUIApplication()
        app.launchArguments = ["-YouDoUITestStore", UUID().uuidString]
        app.launch()
        let start = app.buttons["Use on this device"]
        if start.exists { start.tap() }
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
        if !app.buttons["Inbox"].exists {
            let toggle = app.navigationBars.buttons.firstMatch
            XCTAssertTrue(toggle.exists)
            toggle.tap()
        }
        app.buttons["Inbox"].tap()
        XCTAssertTrue(app.navigationBars["Inbox"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons[title].waitForExistence(timeout: 5))
        XCTAssertEqual(app.buttons.matching(identifier: title).count, 1)
    }
}
