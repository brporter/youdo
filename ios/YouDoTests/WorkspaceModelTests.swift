import SwiftUI
import XCTest
@testable import YouDo

final class WorkspaceModelTests: XCTestCase {
    @MainActor
    func testClosedWorkspaceAndInvalidOrigins() async {
        let model = WorkspaceModel()
        XCTAssertNil(model.workspace)
        XCTAssertThrowsError(try model.exportWorkspace())
        XCTAssertFalse(model.importWorkspace(Workspace()))
        XCTAssertFalse(model.hasPendingEdits)
        XCTAssertNil(model.itemConflict)
        XCTAssertFalse(model.canUndo)
        XCTAssertFalse(model.usesItemSync)
        XCTAssertFalse(model.loadingAccount)
        XCTAssertFalse(model.signedIn)
        XCTAssertEqual(model.reminderScope, "guest")
        model.undoEdit()
        model.resolveConflict(useRemote: true)
        model.resolveItemConflict(keep: true)
        model.scheduleSync()
        let defaults = UserDefaults.standard
        let key = "YouDoAccountOrigin"
        let previous = defaults.object(forKey: key)
        defer { defaults.set(previous, forKey: key) }
        for origin in ["http://example.org", "https://example.org/a/b", "https://name@example.org",
                       "https://example.org/?secret", "https://example.org/#route"] {
            defaults.set(origin, forKey: key)
            model.configureAccount()
            XCTAssertNil(model.accountService)
        }
        await model.signIn("unused")
        await model.deleteAccount()
        await model.checkDeletion()
        XCTAssertFalse(model.accountBusy)
    }

    @MainActor
    func testGuestImportConflictUndoAndReload() throws {
        let defaults = UserDefaults.standard
        let key = "YouDoUITestStore"
        let previous = defaults.object(forKey: key)
        let id = UUID().uuidString
        defaults.set(id, forKey: key)
        defer {
            defaults.set(previous, forKey: key)
            try? GuestStore.deleteAccount("ui-test-" + id)
        }
        let model = WorkspaceModel()
        model.configureAccount()
        model.open()
        XCTAssertNil(model.error)
        XCTAssertEqual(model.workspace, Workspace())
        let initial = Workspace(tasks: [TaskRecord(id: "id", title: "Tea")])
        XCTAssertTrue(model.importWorkspace(initial))
        let imported = try JSONDecoder().decode(Workspace.self, from: model.exportWorkspace())
        XCTAssertEqual(imported, initial)
        XCTAssertTrue(model.canUndo)
        model.undoEdit()
        XCTAssertEqual(model.workspace, Workspace())
        XCTAssertFalse(model.canUndo)
        XCTAssertTrue(model.addDeviceTasks(initial))
        var conflict = initial
        conflict.tasks[0].title = "Coffee"
        XCTAssertFalse(model.importWorkspace(conflict))
        XCTAssertNotNil(model.error)
        XCTAssertFalse(model.change { _ in throw WorkspaceError.storage })
        XCTAssertNotNil(model.error)
        let reopened = WorkspaceModel()
        reopened.open()
        XCTAssertEqual(reopened.workspace, initial)
        XCTAssertNil(reopened.error)
    }

    @MainActor
    func testBackupAndTaskFormsRenderForAGuest() throws {
        let model = WorkspaceModel()
        let task = TaskRecord(title: "Tea", due: "2026-12-12", recurrence: .weekly,
                              steps: [TaskStep(title: "Buy")])
        let list = TaskList(name: "Home")
        model.workspace = Workspace(tasks: [task], lists: [list])
        model.hasDeletionRequest = true
        model.deletionMessage = "Pending"
        model.error = "Offline"
        let file = WorkspaceFile(data: try model.exportWorkspace())
        XCTAssertEqual(WorkspaceFile.readableContentTypes, [.json])
        XCTAssertEqual(try JSONDecoder().decode(Workspace.self, from: file.data), model.workspace)
        let editor = TaskEditor(task: task, lists: [list], today: model.today, model: model)
        let size = CGSize(width: 390, height: 844)
        let settings = UIHostingController(rootView: DataSettings(model: model))
        let form = UIHostingController(rootView: NavigationStack { editor })
        XCTAssertGreaterThan(settings.sizeThatFits(in: size).height, 0)
        XCTAssertGreaterThan(form.sizeThatFits(in: size).height, 0)
        XCTAssertEqual(model.workspace?.tasks.first, task)
    }
}
