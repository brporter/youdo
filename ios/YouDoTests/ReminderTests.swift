import SwiftUI
import UserNotifications
import XCTest
@testable import YouDo

final class ReminderTests: XCTestCase {
    func testKeepReplaceRemoveAndClear() throws {
        let now = Date(milliseconds: 1_000)
        let tasks = [
            TaskRecord(id: "a", title: "Sensitive", reminder: 1_500),
            TaskRecord(id: "b", title: "Other", reminder: 6_000),
            TaskRecord(id: "c", title: "Obsolete", reminder: 7_000)
        ]
        let first = ReminderPlan(workspace: Workspace(tasks: tasks), scope: "guest", pending: [], now: now)
        XCTAssertTrue(first.removed.isEmpty)
        XCTAssertEqual(first.added.map(\.identifier), ["a", "b", "c"])
        let notification = try XCTUnwrap(first.added.first)
        XCTAssertFalse(notification.content.body.contains("Sensitive"))
        XCTAssertEqual(notification.content.userInfo["scope"] as? String, "guest")
        let trigger = try XCTUnwrap(notification.trigger as? UNTimeIntervalNotificationTrigger)
        XCTAssertEqual(trigger.timeInterval, 1)
        XCTAssertFalse(trigger.repeats)

        var workspace = Workspace(tasks: tasks)
        workspace.tasks[1].reminder = 9_000
        workspace.tasks[2].completedAt = 1_000
        let plan = ReminderPlan(workspace: workspace, scope: "guest", pending: first.added, now: now)
        XCTAssertEqual(plan.removed, ["b", "c"])
        XCTAssertEqual(plan.added.map(\.identifier), ["b"])
        XCTAssertEqual((plan.added.first?.trigger as? UNTimeIntervalNotificationTrigger)?.timeInterval, 8)
        let account = ReminderPlan(workspace: workspace, scope: "account", pending: first.added, now: now)
        XCTAssertEqual(account.removed, ["a", "b", "c"])
        XCTAssertEqual(account.added.map(\.identifier), ["a", "b"])
        let clear = ReminderPlan(workspace: nil, scope: "account", pending: account.added, now: now)
        XCTAssertEqual(clear.removed, ["a", "b"])
        XCTAssertTrue(clear.added.isEmpty)
    }

    @MainActor
    func testNotificationRouting() async {
        let delegate = ReminderDelegate()
        let task = TaskRecord(id: "a", title: "Guest task")
        let workspace = Workspace(tasks: [task, TaskRecord(id: "b", title: "Done", completedAt: 1)])
        delegate.destinationScope = "guest"
        delegate.destination = "a"
        XCTAssertNil(delegate.takeDestination(scope: "account", workspace: workspace))
        XCTAssertNil(delegate.takeDestination(scope: "guest", workspace: nil))
        XCTAssertEqual(delegate.takeDestination(scope: "guest", workspace: workspace), task)
        XCTAssertNil(delegate.takeDestination(scope: "guest", workspace: workspace))
        for id in ["b", "missing"] {
            delegate.destination = id
            XCTAssertNil(delegate.takeDestination(scope: "guest", workspace: workspace))
            XCTAssertNil(delegate.destination)
        }
    }

    @MainActor
    func testTaskSectionsRenderWithoutEditing() async throws {
        let model = WorkspaceModel()
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(true, forKey: "guestWorkspaceEnabled")
        let list = TaskList(id: "personal", name: "Personal", sort: .date)
        let tasks = [-1, 0, 1, 5].map { offset in
            let day = model.dates.day(model.now.addingTimeInterval(Double(offset) * 86400))
            return TaskRecord(title: "Task", listId: list.id, due: day, selectedDate: model.today,
                              reminder: 1, priority: true, steps: [TaskStep(title: "First", done: true)])
        }
        let data = Workspace(tasks: tasks + [TaskRecord(title: "Done", completedAt: 1)], lists: [list])
        model.workspace = data
        model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: data)
        model.accountIssue = "Retry"
        model.error = "Offline"
        for view in ["today", "upcoming", "completed", "priority", "search", list.id] {
            let content = WorkspaceView(notifications: ReminderDelegate(), model: model, selection: view)
                .defaultAppStorage(defaults)
                .environment(\.horizontalSizeClass, .compact)
            let host = UIHostingController(rootView: content)
            let size = CGSize(width: 390, height: 844)
            host.view.frame = CGRect(origin: .zero, size: size)
            host.view.layoutIfNeeded()
            XCTAssertGreaterThan(host.sizeThatFits(in: size).height, 0)
            XCTAssertEqual(model.workspace, data)
            XCTAssertNotNil(model.conflict)
        }
    }
}
