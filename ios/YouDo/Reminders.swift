import Foundation
import UserNotifications

@MainActor
protocol ReminderCenter {
    func reminderAuthorization() async -> UNAuthorizationStatus
    func requestAuthorization(options: UNAuthorizationOptions) async throws -> Bool
    func pendingNotificationRequests() async -> [UNNotificationRequest]
    func cancelReminders(withIdentifiers identifiers: [String])
    func add(_ request: UNNotificationRequest) async throws
}

extension UNUserNotificationCenter: ReminderCenter {
    func cancelReminders(withIdentifiers identifiers: [String]) {
        removePendingNotificationRequests(withIdentifiers: identifiers)
    }

    func reminderAuthorization() async -> UNAuthorizationStatus {
        await notificationSettings().authorizationStatus
    }
}

struct ReminderPlan {
    let removed: [String]
    let added: [UNNotificationRequest]

    init(workspace: Workspace?, scope: String, pending: [UNNotificationRequest], now: Date) {
        let future = workspace?.upcomingReminders(at: now) ?? []
        let wanted = Dictionary(uniqueKeysWithValues: future.map { ($0.id, $0.reminderTime) })
        let unchanged = Set(pending.compactMap { request -> String? in
            guard request.content.userInfo["scope"] as? String == scope,
                  let time = request.content.userInfo["reminder"] as? Int64,
                  time == wanted[request.identifier] else { return nil }
            return request.identifier
        })
        removed = pending.map(\.identifier).filter { !unchanged.contains($0) }
        added = future.compactMap { task in
            guard !unchanged.contains(task.id), let time = task.reminder else { return nil }
            let content = UNMutableNotificationContent()
            content.title = "YouDo"
            content.body = "A task reminder is due."
            content.userInfo = ["scope": scope, "reminder": time]
            let delay = max(1, Date(milliseconds: time).timeIntervalSince(now))
            let trigger = UNTimeIntervalNotificationTrigger(timeInterval: delay, repeats: false)
            return UNNotificationRequest(identifier: task.id, content: content, trigger: trigger)
        }
    }
}
