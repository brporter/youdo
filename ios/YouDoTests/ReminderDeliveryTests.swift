import UserNotifications
import XCTest
@testable import YouDo

@MainActor
private final class TestReminderCenter: ReminderCenter {
    var status: UNAuthorizationStatus = .notDetermined
    var requested: UNAuthorizationOptions = []
    var pending: [UNNotificationRequest] = []
    var removed: [String] = []
    var rejected: String?
    var added: [UNNotificationRequest] = []

    func reminderAuthorization() async -> UNAuthorizationStatus { status }

    func requestAuthorization(options: UNAuthorizationOptions) async throws -> Bool {
        requested = options
        status = .authorized
        return true
    }

    func pendingNotificationRequests() async -> [UNNotificationRequest] { pending }

    func cancelReminders(withIdentifiers identifiers: [String]) {
        removed = identifiers
    }

    func add(_ request: UNNotificationRequest) async throws {
        if request.identifier == rejected { throw WorkspaceError.storage }
        added.append(request)
    }
}

@MainActor
final class ReminderDeliveryTests: XCTestCase {
    func testCancelAbsentReminder() async {
        let center: any ReminderCenter = UNUserNotificationCenter.current()
        let identifier = UUID().uuidString

        // Replaying a cancellation must be safe after the reminder is gone.
        center.cancelReminders(withIdentifiers: [identifier])
        center.cancelReminders(withIdentifiers: [identifier])

        let pending = await center.pendingNotificationRequests()
        XCTAssertFalse(pending.contains { $0.identifier == identifier })
    }

    func testPermissionAndDelivery() async throws {
        let model = WorkspaceModel()
        let task = TaskRecord(title: "Call", reminder: Date.distantFuture.milliseconds)
        model.workspace = Workspace(tasks: [task])
        let center = TestReminderCenter()
        await model.updateReminders(using: center, permission: .check)
        XCTAssertTrue(center.requested.isEmpty)
        XCTAssertTrue(center.added.isEmpty)
        await model.updateReminders(using: center, permission: .request)
        XCTAssertEqual(center.requested, [.alert, .sound])
        let request = try XCTUnwrap(center.added.first)
        XCTAssertEqual(request.identifier, task.id)
        XCTAssertFalse(request.content.body.contains(task.title))

        center.pending = [request]
        center.requested = []
        center.added = []
        center.status = .provisional
        await model.updateReminders(using: center, permission: .request)
        XCTAssertTrue(center.requested.isEmpty)
        XCTAssertTrue(center.added.isEmpty)
        XCTAssertTrue(center.removed.isEmpty)

        center.status = .denied
        await model.updateReminders(using: center, permission: .request)
        XCTAssertTrue(center.requested.isEmpty)
        XCTAssertEqual(center.removed, [task.id])
        XCTAssertTrue(center.added.isEmpty)
    }

    func testDeliveryFailure() async {
        let model = WorkspaceModel()
        let center = TestReminderCenter()
        center.status = .authorized
        let task = TaskRecord(title: "Call", reminder: Date.distantFuture.milliseconds)
        center.rejected = task.id
        model.workspace = Workspace(tasks: [task])
        await model.updateReminders(using: center, permission: .check)
        XCTAssertNotNil(model.error)
    }

    func testCancelledRefresh() async {
        let model = WorkspaceModel()
        let center = TestReminderCenter()
        center.status = .authorized
        center.pending = [UNNotificationRequest(identifier: "old", content: UNMutableNotificationContent(), trigger: nil)]
        let refresh = Task { await model.updateReminders(using: center, permission: .check) }
        refresh.cancel()
        await refresh.value
        XCTAssertTrue(center.removed.isEmpty)
    }
}
