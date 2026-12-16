import Foundation
import XCTest
@testable import YouDo

final class WorkspaceTests: XCTestCase {
    private let dates = TaskDates(timeZone: TimeZone(secondsFromGMT: 0)!)
    private let coffee = TaskRecord(id: "a", title: "Coffee")
    private let bread = TaskRecord(id: "b", title: "Bread")
    private let tea = TaskRecord(id: "c", title: "Tea")

    func testRejectsInvalidRecordsAndReferences() throws {
        let group = ListGroup(id: "g", name: "Home")
        let list = TaskList(id: "l", name: "Shopping", groupId: group.id)
        let task = TaskRecord(id: "t", title: "Coffee", listId: list.id, due: "2024-02-29",
                              recurrence: .monthly, reminder: 0, anchorDay: 29, successorId: "next")
        let complete = Workspace(tasks: [task], lists: [list], groups: [group])
        XCTAssertEqual(try complete.validated(), complete)
        let step = TaskStep(id: "one", title: "Buy")
        for invalid in [
            Workspace(tasks: [coffee, coffee]), Workspace(tasks: [task]),
            Workspace(lists: [list]), Workspace(groups: [group, group]),
            Workspace(lists: [TaskList(id: "search", name: "Reserved")]),
            Workspace(groups: [ListGroup(name: "\u{feff} ")]),
            Workspace(tasks: [TaskRecord(id: "a/b", title: "Bad")]),
            Workspace(tasks: [TaskRecord(title: "B", due: "2023-02-29")]),
            Workspace(tasks: [TaskRecord(title: "B", selectedDate: "2026-13-10")]),
            Workspace(tasks: [TaskRecord(title: "B", due: "invalid")]),
            Workspace(tasks: [TaskRecord(title: "B", recurrence: .daily)]),
            Workspace(tasks: [TaskRecord(title: "B", reminder: Int64.max)]),
            Workspace(tasks: [TaskRecord(title: "B", steps: [step, step])]),
            Workspace(tasks: [TaskRecord(title: "B", anchorDay: 0)]),
            Workspace(tasks: [TaskRecord(id: "t", title: "B", successorId: "t")])
        ] {
            XCTAssertThrowsError(try invalid.validated())
        }
    }

    func testScheduleUsesDueThenUndeliveredReminder() throws {
        var task = coffee
        XCTAssertEqual(task.scheduledDay(dates), "")
        task.reminder = 0
        XCTAssertEqual(task.scheduledDay(dates), "1970-01-01")
        task.reminderDelivered = true
        XCTAssertEqual(task.scheduledDay(dates), "")
        task.due = "2026-12-15"
        XCTAssertEqual(task.scheduledDay(dates), task.due)
        let completion = try XCTUnwrap(dates.parse("2026-12-18"))
        XCTAssertNil(dates.nextDue(task, after: completion))
        for (rule, expected) in [(Recurrence.daily, "2026-12-19"), (.weekdays, "2026-12-21"),
                                 (.weekly, "2026-12-22"), (.monthly, "2027-01-15")] {
            task.recurrence = rule
            XCTAssertEqual(dates.nextDue(task, after: completion), dates.parse(expected))
        }
        task.due = "2026-11-29"
        XCTAssertEqual(dates.nextDue(task, after: completion), dates.parse("2026-12-29"))
    }

    func testCompletingAndReopeningAMonthEndSeries() throws {
        let due = try XCTUnwrap(dates.parse("2024-01-31"))
        let original = TaskRecord(id: "one", title: "Rent", due: dates.day(due), selectedDate: dates.day(due),
                                  recurrence: .monthly, reminder: due.milliseconds, reminderDelivered: true,
                                  reminderDismissed: true, steps: [TaskStep(id: "x", title: "Pay", done: true)])
        var state = Workspace(tasks: [original])
        state.complete("one", now: due, dates: dates) { "two" }
        state.complete("one", now: due, dates: dates)
        XCTAssertEqual(state.tasks.count, 2)
        let next = try XCTUnwrap(state.tasks.last)
        XCTAssertEqual(next.due, "2024-02-29")
        XCTAssertEqual(next.anchorDay, 31)
        XCTAssertEqual(next.reminder, dates.parse(next.due)?.milliseconds)
        XCTAssertEqual(next.selectedDate, "")
        XCTAssertFalse(next.reminderDelivered)
        XCTAssertNil(next.reminderDismissed)
        XCTAssertEqual(next.steps.first?.done, false)
        var later = state
        later.complete("two", now: due, dates: dates)
        XCTAssertEqual(later.tasks.last?.due, "2024-03-31")
        XCTAssertThrowsError(try later.reopen("one"))
        try state.reopen("one")
        try state.reopen("one")
        XCTAssertEqual(state.tasks, [original])
        state.tasks = [coffee]
        state.complete(coffee.id, now: due, dates: dates)
        XCTAssertEqual(state.tasks.first?.completedAt, due.milliseconds)
    }

    func testMergeConflictsAndOrder() throws {
        let base = Workspace(tasks: [coffee, bread, tea])
        let left = Workspace(tasks: [bread, coffee, tea])
        let right = Workspace(tasks: [coffee, tea, bread])
        XCTAssertEqual(try Workspace.merge(base: base, local: base, remote: right), right)
        XCTAssertEqual(try Workspace.merge(base: base, local: left, remote: base), left)
        XCTAssertThrowsError(try Workspace.merge(base: base, local: left, remote: right))
        var edited = coffee
        edited.title = "Beans"
        let milk = TaskRecord(id: "m", title: "Milk")
        let additions = Workspace(tasks: [edited, milk, bread, tea])
        let expected = Workspace(tasks: [bread, edited, milk, tea])
        XCTAssertEqual(try Workspace.merge(base: base, local: left, remote: additions), expected)
        XCTAssertEqual(try Workspace.merge(base: base, local: additions, remote: left), expected)
        XCTAssertThrowsError(try Workspace.merge(base: base, local: additions, remote: Workspace(tasks: [bread, tea])))
    }

    func testGuestCopiesStayLinkedAndIdempotent() throws {
        let group = ListGroup(id: "g", name: "Home")
        let list = TaskList(id: "l", name: "Shopping", groupId: group.id)
        var task = coffee
        task.listId = list.id
        task.successorId = bread.id
        let account = Workspace(tasks: [task, bread], lists: [list], groups: [group])
        var guest = account
        guest.groups[0].name = "Family"
        let merged = try account.addingGuestWorkspace(guest)
        XCTAssertEqual(merged.groups.count, 2)
        XCTAssertEqual(merged.lists.last?.groupId, merged.groups.last?.id)
        XCTAssertEqual(merged.tasks.count, 4)
        let copy = try XCTUnwrap(merged.tasks.first { $0.id.hasPrefix("guest-") })
        XCTAssertEqual(copy.listId, merged.lists.last?.id)
        XCTAssertEqual(copy.successorId, merged.tasks.last?.id)
        XCTAssertEqual(try merged.addingGuestWorkspace(guest), merged)
        XCTAssertEqual(try account.addingGuestWorkspace(account), account)
    }

    func testPresentationNamesAndIdentifiers() {
        XCTAssertEqual(Builtin.allCases.map(\.icon), ["sun.max", "tray", "calendar", "flag", "checkmark.circle"])
        XCTAssertEqual(Builtin.allCases.map(\.title), Builtin.allCases.map { $0.id.capitalized })
        XCTAssertEqual(ListSort.allCases.map(\.label), ["Manual", "Due date", "Priority", "Title"])
        XCTAssertEqual(ListSort.allCases.map(\.id), ListSort.allCases.map(\.rawValue))
        XCTAssertEqual(Recurrence.allCases.map(\.label), ["Never", "Daily", "Weekdays", "Weekly", "Monthly"])
        XCTAssertEqual(Recurrence.allCases.map(\.id), Recurrence.allCases.map(\.rawValue))
    }
}

final class TaskQueryTests: XCTestCase {
    func testListsAndSearch() {
        let first = TaskRecord(title: "Tea", selectedDate: "2026-10-10", notes: "Milk  first")
        let second = TaskRecord(title: "Coffee", due: "2026-10-12", priority: true, steps: [TaskStep(title: "Buy beans")])
        let third = TaskRecord(title: "Water", due: "2026-10-11")
        let done = TaskRecord(title: "Done", listId: "other", due: "2026-10-11", completedAt: 1, priority: true)
        let last = TaskRecord(title: "Read", listId: "other", completedAt: 2)
        let value = Workspace(tasks: [first, second, third, done, last])
        func visible(_ view: String, _ sort: ListSort = .manual, query: String = "") -> [TaskRecord] {
            value.visibleTasks(view: view, sort: sort, query: query, today: "2026-10-10", dates: TaskDates())
        }
        XCTAssertEqual(visible("today"), [first])
        XCTAssertEqual(visible("upcoming"), [third, second])
        XCTAssertEqual(visible("priority"), [second])
        XCTAssertEqual(visible("completed"), [last, done])
        XCTAssertEqual(visible("inbox"), [first, second, third])
        XCTAssertEqual(visible("inbox", .date), [third, second, first])
        XCTAssertEqual(visible("inbox", .priority), [second, first, third])
        XCTAssertEqual(visible("inbox", .title), [second, first, third])
        XCTAssertEqual(visible("search", query: "  "), [])
        XCTAssertEqual(visible("search", query: " MILK first "), [first])
        XCTAssertEqual(visible("search", query: "buy   BEANS"), [second])
        XCTAssertEqual(visible("search", query: "wat"), [third])
    }

    func testSuggestionPrecedence() throws {
        let dates = TaskDates()
        let now = try XCTUnwrap(dates.parse("2026-10-10"))
        let tasks = [
            TaskRecord(title: "Prioritized", priority: true),
            TaskRecord(title: "Today", due: "2026-10-10", priority: true),
            TaskRecord(title: "Late", due: "2026-10-01", priority: true),
            TaskRecord(title: "Selected", due: "2026-10-01", selectedDate: "2026-10-09"),
            TaskRecord(title: "Already added", selectedDate: "2026-10-10", priority: true),
            TaskRecord(title: "Finished", completedAt: 1, priority: true)
        ]
        let choices = Workspace(tasks: tasks).suggestions(now: now, dates: dates)
        XCTAssertEqual(choices.map { $0.0.title }, ["Selected", "Late", "Today", "Prioritized"])
        XCTAssertEqual(choices.map { $0.1 }, ["From yesterday", "Overdue", "Due today", "Priority"])
    }

    func testReminderCapacity() {
        let tasks = (1...65).reversed().map { TaskRecord(title: "Task", reminder: Int64($0)) }
        let workspace = Workspace(tasks: tasks + [TaskRecord(title: "Done", reminder: 4, completedAt: 2)])
        let result = workspace.upcomingReminders(at: Date(milliseconds: 2))
        XCTAssertEqual(result.compactMap(\.reminder), (3...62).map(Int64.init))
    }
}

final class WorkspaceEditTests: XCTestCase {
    func testSiblingMovesAndRemoval() throws {
        let first = TaskList(id: "a", name: "One", groupId: "g")
        let second = TaskList(id: "b", name: "Two", groupId: "g")
        let other = TaskList(id: "c", name: "Three")
        var workspace = Workspace(tasks: [TaskRecord(title: "Keep"), TaskRecord(title: "Move", listId: first.id)],
                                  lists: [first, other, second], groups: [ListGroup(id: "g", name: "Home")])
        workspace.moveList(first, direction: -1)
        XCTAssertEqual(workspace.lists, [first, other, second])
        workspace.moveList(first, direction: 1)
        XCTAssertEqual(workspace.lists, [second, other, first])
        workspace.ungroup("g")
        XCTAssertTrue(workspace.groups.isEmpty)
        XCTAssertTrue(workspace.lists.allSatisfy { $0.groupId.isEmpty })
        workspace.removeList(first.id, moveTo: other.id)
        XCTAssertEqual(workspace.tasks.map(\.listId), ["inbox", "c"])
        workspace.removeList(other.id, moveTo: nil)
        XCTAssertEqual(try workspace.validated().tasks.map(\.title), ["Keep"])
    }

    func testTaskCaptureDefaults() {
        let workspace = Workspace(lists: [TaskList(id: "abc", name: "Home")])
        func capture(_ view: String, _ text: String = " Tea ") -> TaskRecord? {
            workspace.newTask(text, in: view, today: "2026-01-20", due: "2026-02-10")
        }
        XCTAssertNil(capture("today", " \n "))
        XCTAssertEqual(capture("today")?.selectedDate, "2026-01-20")
        XCTAssertEqual(capture("priority")?.priority, true)
        XCTAssertEqual(capture("upcoming")?.due, "2026-02-10")
        XCTAssertEqual(capture("abc")?.listId, "abc")
        XCTAssertEqual(capture("inbox")?.title, "Tea")
    }

    func testDraftPreservesRemoteNotes() throws {
        let task = TaskRecord(title: "Tea", reminder: 10, reminderDelivered: true, reminderDismissed: true)
        var workspace = Workspace(tasks: [task])
        workspace.tasks[0].notes = "Milk"
        var draft = task
        draft.reminder = 20
        draft.title = " Coffee "
        try workspace.saveDraft(draft, baseline: task)
        XCTAssertEqual(workspace.tasks[0].notes, "Milk")
        XCTAssertEqual(workspace.tasks[0].title, "Coffee")
        XCTAssertFalse(workspace.tasks[0].reminderDelivered)
        XCTAssertNil(workspace.tasks[0].reminderDismissed)
        workspace.tasks.removeAll()
        XCTAssertThrowsError(try workspace.saveDraft(draft, baseline: task))
    }
}
