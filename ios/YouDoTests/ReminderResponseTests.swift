import Foundation
import UserNotifications
import XCTest
@testable import YouDo

@MainActor
final class ReminderResponseTests: XCTestCase {
    // The system constructs delivered notifications. Decode a secure archive using
    // their public property names so these tests never schedule a notification.
    private func decode<T: NSSecureCoding>(_ type: T.Type, fields: [String: Any]) throws -> T {
        let writer = NSKeyedArchiver(requiringSecureCoding: true)
        for (key, value) in fields { writer.encode(value, forKey: key) }
        writer.finishEncoding()
        let reader = try NSKeyedUnarchiver(forReadingFrom: writer.encodedData)
        reader.requiresSecureCoding = true
        defer { reader.finishDecoding() }
        return try XCTUnwrap(type.init(coder: reader))
    }

    private func response(to request: UNNotificationRequest) throws -> UNNotificationResponse {
        let delivered = try decode(UNNotification.self, fields: [
            #keyPath(UNNotification.date): Date(),
            #keyPath(UNNotification.request): request
        ])
        return try decode(UNNotificationResponse.self, fields: [
            #keyPath(UNNotificationResponse.notification): delivered,
            #keyPath(UNNotificationResponse.actionIdentifier): UNNotificationDefaultActionIdentifier
        ])
    }

    func testResponseOpensPlannedTaskOnceInItsOriginalWorkspace() async throws {
        let task = TaskRecord(id: "task", title: "Call", reminder: 9_000)
        let workspace = Workspace(tasks: [task])
        let plan = ReminderPlan(workspace: workspace, scope: "guest", pending: [], now: Date(milliseconds: 1_000))
        let request = try XCTUnwrap(plan.added.first)
        let delegate = ReminderDelegate()
        await delegate.userNotificationCenter(.current(), didReceive: try response(to: request))

        XCTAssertEqual(delegate.destinationScope, "guest")
        XCTAssertEqual(delegate.destination, task.id)
        XCTAssertNil(delegate.takeDestination(scope: "account", workspace: workspace))
        XCTAssertEqual(delegate.takeDestination(scope: "guest", workspace: workspace), task)
        XCTAssertNil(delegate.takeDestination(scope: "guest", workspace: workspace))
    }

    func testUnscopedResponseCannotReuseThePreviousWorkspace() async throws {
        let delegate = ReminderDelegate()
        delegate.destinationScope = "guest"
        delegate.destination = "old"
        let task = TaskRecord(id: "new", title: "New task")
        let request = UNNotificationRequest(identifier: task.id, content: UNMutableNotificationContent(), trigger: nil)
        await delegate.userNotificationCenter(.current(), didReceive: try response(to: request))

        XCTAssertNil(delegate.destinationScope)
        XCTAssertEqual(delegate.destination, task.id)
        XCTAssertNil(delegate.takeDestination(scope: "guest", workspace: Workspace(tasks: [task])))
    }
}
