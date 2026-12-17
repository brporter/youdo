import BackgroundTasks
import UIKit

@MainActor
protocol UploadWindow: AnyObject {
    var expirationHandler: (() -> Void)? { get set }
    func setTaskCompleted(success: Bool)
}

extension BGTask: UploadWindow {}

@MainActor
enum BackgroundUpload {
    private static let identifier = "com.getyoudo.ios.upload"

    static func register(_ model: WorkspaceModel) {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: identifier, using: .main,
                                        launchHandler: model.runUpload)
    }

    static func request() {
        let request = BGProcessingTaskRequest(identifier: identifier)
        request.requiresNetworkConnectivity = true
        // Foreground sync remains available if iOS declines background work.
        try? BGTaskScheduler.shared.submit(request)
    }

    static func cancel() {
        BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: identifier)
    }
}

// Give an active sync time to finish when the user switches apps.
@MainActor
final class UploadLease {
    private var identifier = UIBackgroundTaskIdentifier.invalid

    func begin() {
        guard identifier == .invalid else { return }
        identifier = UIApplication.shared.beginBackgroundTask(withName: "Upload edits", expirationHandler: end)
    }

    func end() {
        guard identifier != .invalid else { return }
        UIApplication.shared.endBackgroundTask(identifier)
        identifier = .invalid
    }
}
