import Foundation
import XCTest
@testable import YouDo

final class WorkspaceDefaultsTests: XCTestCase {
    func testStepValidation() throws {
        let list = TaskList(name: "Shopping")
        let task = TaskRecord(title: "Order", listId: list.id, steps: [TaskStep(title: "Pay")])
        var workspace = Workspace(tasks: [task], lists: [list])
        XCTAssertEqual(try workspace.validated(), workspace)
        workspace.tasks[0].steps[0].title = "  "
        XCTAssertThrowsError(try workspace.validated())
    }

    func testMissingTimes() {
        let task = TaskRecord(title: "Someday")
        XCTAssertEqual(task.reminderTime, 0)
        XCTAssertEqual(task.completionTime, 0)
        XCTAssertTrue(Workspace(tasks: [task]).upcomingReminders(at: Date()).isEmpty)
        XCTAssertEqual(DateComponents().dayString, "0000-00-00")
        XCTAssertEqual(TaskDates().optionalDay(nil), "")
    }

    func testMergePrepend() throws {
        let original = TaskList(name: "Existing")
        let new = TaskList(name: "First")
        let result = try Workspace.mergeRecords([original], [new, original], [original])
        XCTAssertEqual(result, [new, original])
    }
}
