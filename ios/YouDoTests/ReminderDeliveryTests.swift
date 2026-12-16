import UserNotifications
import XCTest
@testable import YouDo

@MainActor
private final class TestReminderCenter: ReminderCenter {
    var status: UNAuthorizationStatus = .notDetermined
    var requested: UNAuthorizationOptions = []
    var pending: [UNNotificationRequest] = []
    var removed: [String] = []
    var added: [UNNotificationRequest] = []

    func reminderAuthorization() async -> UNAuthorizationStatus { status }

    func requestAuthorization(options: UNAuthorizationOptions) async throws -> Bool {
        requested = options
        status = .authorized
        return true
    }

    func pendingNotificationRequests() async -> [UNNotificationRequest] { pending }

    func removePendingNotificationRequests(withIdentifiers identifiers: [String]) {
        removed = identifiers
    }

    func add(_ request: UNNotificationRequest) async throws {
        added.append(request)
    }
}

@MainActor
final class ReminderDeliveryTests: XCTestCase {
    func testPermissionAndDelivery() async throws {
        let model = WorkspaceModel()
        let task = TaskRecord(title: "Call", reminder: Date.distantFuture.milliseconds)
        model.workspace = Workspace(tasks: [task])
        let center = TestReminderCenter()
        await model.updateReminders(using: center, requestPermission: false)
        XCTAssertTrue(center.requested.isEmpty)
        XCTAssertTrue(center.added.isEmpty)
        await model.updateReminders(using: center, requestPermission: true)
        XCTAssertEqual(center.requested, [.alert, .sound])
        let request = try XCTUnwrap(center.added.first)
        XCTAssertEqual(request.identifier, task.id)
        XCTAssertFalse(request.content.body.contains(task.title))

        center.pending = [request]
        center.requested = []
        center.added = []
        center.status = .provisional
        await model.updateReminders(using: center, requestPermission: true)
        XCTAssertTrue(center.requested.isEmpty)
        XCTAssertTrue(center.added.isEmpty)
        XCTAssertTrue(center.removed.isEmpty)

        center.status = .denied
        await model.updateReminders(using: center, requestPermission: true)
        XCTAssertTrue(center.requested.isEmpty)
        XCTAssertEqual(center.removed, [task.id])
        XCTAssertTrue(center.added.isEmpty)
    }

    func testCancelledRefresh() async {
        let model = WorkspaceModel()
        let center = TestReminderCenter()
        center.status = .authorized
        center.pending = [UNNotificationRequest(identifier: "old", content: UNMutableNotificationContent(), trigger: nil)]
        let refresh = Task { await model.updateReminders(using: center, requestPermission: false) }
        refresh.cancel()
        await refresh.value
        XCTAssertTrue(center.removed.isEmpty)
    }
}
