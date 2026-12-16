import XCTest
@testable import YouDo

@MainActor
final class WorkspaceActionTests: XCTestCase {
    private func withGuest(_ test: (WorkspaceModel) throws -> Void) throws {
        let defaults = UserDefaults.standard
        let key = "YouDoUITestStore"
        let previous = defaults.object(forKey: key)
        let id = UUID().uuidString
        defaults.set(id, forKey: key)
        defer {
            defaults.set(previous, forKey: key)
            try? GuestStore.deleteAccount("ui-test-" + id)
        }
        let model = WorkspaceModel()
        model.configureAccount()
        model.open()
        try test(model)
        XCTAssertNil(model.error)
    }

    func testOrganizeLists() throws {
        try withGuest { model in
            model.createGroup(" ")
            XCTAssertTrue(try XCTUnwrap(model.workspace).groups.isEmpty)
            model.createGroup(" Home ")
            let group = try XCTUnwrap(model.workspace?.groups.first)
            XCTAssertEqual(group.name, "Home")
            XCTAssertNil(model.createList("\n"))
            let first = try XCTUnwrap(model.createList(" Groceries "))
            let second = try XCTUnwrap(model.createList("School"))
            model.renameList(first, to: "  ")
            let original = try XCTUnwrap(model.workspace?.lists.first)
            XCTAssertEqual(original.name, "Groceries")
            model.moveList(original, direction: 1)
            XCTAssertEqual(model.workspace?.lists.map(\.id), [second, first])
            model.renameList(first, to: " Shopping\n")
            model.sortList(first, by: .priority)
            model.group(first, in: group.id)
            let updated = try XCTUnwrap(model.workspace?.lists.last)
            XCTAssertEqual(updated.name, "Shopping")
            XCTAssertEqual(updated.sort, .priority)
            XCTAssertEqual(updated.groupId, group.id)
            model.ungroup(group.id)
            XCTAssertEqual(model.workspace?.lists.last?.groupId, "")
            XCTAssertEqual(model.workspace?.groups, [])
        }
    }

    func testRemoveAndRestoreLists() throws {
        try withGuest { model in
            let id = try XCTUnwrap(model.createList("Home"))
            XCTAssertTrue(model.addTask(" Call ", to: id, due: model.now))
            let original = try XCTUnwrap(model.workspace)
            XCTAssertEqual(original.tasks.first?.title, "Call")
            XCTAssertTrue(model.removeList(id, moveTo: "inbox"))
            XCTAssertEqual(model.workspace?.tasks.first?.listId, "inbox")
            model.undoEdit()
            XCTAssertEqual(model.workspace, original)
            XCTAssertTrue(model.removeList(id, moveTo: nil))
            XCTAssertEqual(model.workspace?.tasks, [])
            model.undoEdit()
            XCTAssertEqual(model.workspace, original)
        }
    }

    func testTaskActionsPersist() throws {
        try withGuest { model in
            XCTAssertFalse(model.addTask(" ", to: "today", due: model.now))
            XCTAssertTrue(model.addTask("Read", to: "upcoming", due: model.now))
            let id = try XCTUnwrap(model.workspace?.tasks.first?.id)
            model.togglePriority(id)
            model.selectToday(id)
            model.dismissReminder(id)
            model.open()
            let task = try XCTUnwrap(model.workspace?.tasks.first)
            XCTAssertEqual(task.due, model.today)
            XCTAssertEqual(task.selectedDate, model.today)
            XCTAssertTrue(task.priority)
            XCTAssertTrue(task.reminderDelivered)
            XCTAssertEqual(task.reminderDismissed, true)
            model.complete(id)
            XCTAssertEqual(model.workspace?.tasks.first?.completedAt, model.now.milliseconds)
            model.reopen(id)
            XCTAssertEqual(model.workspace?.tasks.first, task)
        }
    }

    func testStaleActions() throws {
        let closed = WorkspaceModel()
        XCTAssertNil(closed.createList("Home"))
        XCTAssertFalse(closed.addTask("Read", to: "today", due: closed.now))
        try withGuest { model in
            let before = model.workspace
            model.renameList("removed", to: "Work")
            model.togglePriority("removed")
            XCTAssertEqual(model.workspace, before)
        }
    }
}
