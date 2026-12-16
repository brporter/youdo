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
