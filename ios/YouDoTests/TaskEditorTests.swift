import SwiftUI
import XCTest
@testable import YouDo

@MainActor
func withEditorStore(_ test: (WorkspaceModel) throws -> Void) rethrows {
    let defaults = UserDefaults.standard
    let key = "YouDoUITestStore"
    let old = defaults.object(forKey: key)
    let id = UUID().uuidString
    defaults.set(id, forKey: key)
    defer {
        defaults.set(old, forKey: key)
        try? WorkspaceDatabase.deleteAccount("ui-test-" + id)
    }
    let model = WorkspaceModel()
    model.open()
    try test(model)
}

@MainActor
final class TaskEditorTests: XCTestCase {
    private let today = "2026-04-30"

    func testScheduleAndSteps() throws {
        let model = WorkspaceModel()
        let list = TaskList(name: "Shopping")
        let draft = TaskDraft(TaskRecord(title: "Order", listId: list.id))
        let form = TaskEditorForm(draft: draft, lists: [list], today: today, model: model,
                                  refresh: { _ in XCTFail() }, close: { XCTFail() })
        XCTAssertFalse(form.selectedToday.wrappedValue)
        form.selectedToday.wrappedValue = true
        XCTAssertEqual(draft.task.selectedDate, today)
        form.selectedToday.wrappedValue = false
        XCTAssertTrue(draft.task.selectedDate.isEmpty)

        XCTAssertFalse(form.hasDueDate.wrappedValue)
        XCTAssertTrue(model.dates.calendar.isDateInToday(form.dueDate.wrappedValue))
        form.hasDueDate.wrappedValue = true
        XCTAssertEqual(model.dates.day(form.dueDate.wrappedValue), today)
        draft.task.anchorDay = 30
        draft.task.recurrence = .monthly
        form.dueDate.wrappedValue = try XCTUnwrap(model.dates.parse("2026-05-01"))
        XCTAssertNil(draft.task.anchorDay)
        XCTAssertEqual(draft.task.due, "2026-05-01")

        XCTAssertFalse(form.hasReminder.wrappedValue)
        let start = Date().milliseconds
        form.hasReminder.wrappedValue = true
        let reminder = try XCTUnwrap(draft.task.reminder)
        XCTAssertTrue((start...Date().milliseconds).contains(reminder - 3_600_000))
        let binding = form.reminderDate(reminder)
        XCTAssertEqual(binding.wrappedValue.milliseconds, reminder)
        binding.wrappedValue = Date(milliseconds: 100)
        XCTAssertEqual(draft.task.reminder, 100)

        draft.stepTitle = "  Pay\n"
        form.addStep()
        XCTAssertTrue(draft.stepTitle.isEmpty)
        XCTAssertEqual(draft.task.steps.map(\.title), ["Pay"])
        model.error = "Save failed"
        let editor = TaskEditor(task: draft.task, lists: [list], today: today, model: model)
        let installed = editor.body
        installed.refresh(.check)
        installed.close()
        _ = form.body
        _ = form.listOptions.content(list)
        _ = form.repeatOptions.content(.monthly)
        _ = form.stepRow(.constant(try XCTUnwrap(draft.task.steps.first)))

        form.deleteSteps(IndexSet(integer: 0))
        XCTAssertTrue(draft.task.steps.isEmpty)
        form.hasDueDate.wrappedValue = false
        XCTAssertEqual(draft.task.due, "")
        XCTAssertEqual(draft.task.recurrence, .none)
        form.hasReminder.wrappedValue = false
        XCTAssertNil(draft.task.reminder)
    }

    func testSaveAndRemove() {
        withEditorStore { model in
            let task = TaskRecord(title: "Original", reminderDelivered: true)
            XCTAssertTrue(model.importWorkspace(Workspace(tasks: [task])))
            let draft = TaskDraft(task)
            var refreshes = [WorkspaceModel.Permission]()
            var closed = 0
            let form = TaskEditorForm(draft: draft, lists: [], today: today, model: model,
                                      refresh: { refreshes.append($0) }, close: { closed += 1 })
            draft.task.title = " Updated "
            draft.task.reminder = 50
            form.save()
            XCTAssertEqual(model.workspace?.tasks.first?.title, "Updated")
            XCTAssertEqual(model.workspace?.tasks.first?.reminderDelivered, false)
            XCTAssertEqual(refreshes, [.request])
            XCTAssertEqual(closed, 1)

            form.requestRemoval()
            XCTAssertTrue(draft.confirmRemoval)
            form.remove()
            XCTAssertEqual(model.workspace?.tasks, [])
            XCTAssertEqual(model.undo?.tasks.first?.id, task.id)
            XCTAssertEqual(closed, 2)

            form.save()
            XCTAssertNotNil(model.error)
            XCTAssertEqual(refreshes, [.request])
            XCTAssertEqual(closed, 2)
        }
    }
}
