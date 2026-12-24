import AuthenticationServices
import SwiftUI
import UserNotifications

@main
struct YouDoApp: App {
    @UIApplicationDelegateAdaptor(ReminderDelegate.self) private var notifications

    var body: some Scene {
        WindowGroup {
            WorkspaceView(notifications: notifications, model: notifications.model)
                .onOpenURL(perform: AppClient.handle)
                .tint(Color(.actionTint))
        }
    }
}

@MainActor @Observable
final class ReminderDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    let model = WorkspaceModel()
    var destination: String?
    var destinationScope: String?

    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        BackgroundUpload.register(model)
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func takeDestination(scope: String, workspace: Workspace?) -> TaskRecord? {
        guard destinationScope == scope, let destination, let workspace else { return nil }
        self.destination = nil
        return workspace.tasks.first { $0.id == destination && $0.completedAt == nil }
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let request = response.notification.request
        let identifier = request.identifier
        let scope = request.content.userInfo["scope"] as? String
        await MainActor.run {
            destinationScope = scope
            destination = identifier
        }
    }
}
