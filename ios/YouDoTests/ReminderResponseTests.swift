import Foundation
import UserNotifications
import XCTest
@testable import YouDo

@MainActor
final class ReminderResponseTests: XCTestCase {
    // The system constructs delivered notifications. Decode a secure archive using
    // their public property names so these tests never schedule a notification.
    nonisolated private static func decode<T: NSSecureCoding>(_ type: T.Type, fields: [String: Any]) throws -> T {
        let writer = NSKeyedArchiver(requiringSecureCoding: true)
        for (key, value) in fields { writer.encode(value, forKey: key) }
        writer.finishEncoding()
        let reader = try NSKeyedUnarchiver(forReadingFrom: writer.encodedData)
        reader.requiresSecureCoding = true
        defer { reader.finishDecoding() }
        return try XCTUnwrap(type.init(coder: reader))
    }

    nonisolated private static func deliver(_ data: Data, to delegate: ReminderDelegate) async throws {
        let request = try XCTUnwrap(NSKeyedUnarchiver.unarchivedObject(ofClass: UNNotificationRequest.self, from: data))
        let delivered = try decode(UNNotification.self, fields: [
            #keyPath(UNNotification.date): Date(),
            #keyPath(UNNotification.request): request
        ])
        let response = try decode(UNNotificationResponse.self, fields: [
            #keyPath(UNNotificationResponse.notification): delivered,
            #keyPath(UNNotificationResponse.actionIdentifier): UNNotificationDefaultActionIdentifier
        ])
        await delegate.userNotificationCenter(.current(), didReceive: response)
    }

    func testResponseOpensPlannedTaskOnceInItsOriginalWorkspace() async throws {
        let task = TaskRecord(id: "task", title: "Call", reminder: 9_000)
        let workspace = Workspace(tasks: [task])
        let plan = ReminderPlan(workspace: workspace, scope: "guest", pending: [], now: Date(milliseconds: 1_000))
        let request = try XCTUnwrap(plan.added.first)
        let delegate = ReminderDelegate()
        let data = try NSKeyedArchiver.archivedData(withRootObject: request, requiringSecureCoding: true)
        try await Self.deliver(data, to: delegate)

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
        let data = try NSKeyedArchiver.archivedData(withRootObject: request, requiringSecureCoding: true)
        try await Self.deliver(data, to: delegate)

        XCTAssertNil(delegate.destinationScope)
        XCTAssertEqual(delegate.destination, task.id)
        XCTAssertNil(delegate.takeDestination(scope: "guest", workspace: Workspace(tasks: [task])))
    }
}
