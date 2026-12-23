import SwiftUI
import XCTest
@testable import YouDo

@MainActor
final class DataSettingsTests: XCTestCase {
    func testBackupTransfer() async throws {
        let workspace = Workspace(tasks: [TaskRecord(title: "Export a task")])
        let data = try JSONEncoder().encode(workspace)
        let file = WorkspaceFile(data: data)
        let exported: Data
        if #available(iOS 18.2, macOS 15.2, *) {
            exported = try await file.exported(as: .json)
        } else {
            let provider = NSItemProvider()
            provider.register(file)
            exported = try await withCheckedThrowingContinuation { continuation in
                provider.loadDataRepresentation(forTypeIdentifier: "public.json") { bytes, error in
                    if let bytes { continuation.resume(returning: bytes) }
                    else { continuation.resume(throwing: error ?? WorkspaceError.invalid) }
                }
            }
        }
        XCTAssertEqual(try JSONDecoder().decode(Workspace.self, from: exported), workspace)
    }

    func testBackupActions() throws {
        try withEditorStore { model in
            let incoming = Workspace(tasks: [TaskRecord(title: "Import me")])
            let file = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
            try JSONEncoder().encode(incoming).write(to: file)
            defer { try? FileManager.default.removeItem(at: file) }
            let state = DataSettingsState()
            let form = DataSettingsForm(state: state, model: model, close: { XCTFail() })
            form.requestImport()
            XCTAssertTrue(state.importing)
            form.read(.success(file))
            XCTAssertEqual(state.backup.imported, incoming)
            XCTAssertEqual(model.workspace, Workspace())
            _ = form.body
            form.cancelImport()
            XCTAssertNil(state.backup.imported)
            form.read(.success(file))
            form.acceptImport()
            XCTAssertEqual(model.workspace, incoming)

            form.requestExport()
            XCTAssertTrue(state.confirmReadable)
            form.export()
            let bytes = try XCTUnwrap(state.backup.exportFile?.data)
            XCTAssertEqual(try JSONDecoder().decode(Workspace.self, from: bytes), incoming)
            form.cancelExport()
            XCTAssertFalse(state.backup.exporting)
            XCTAssertNil(state.backup.exportFile)
            form.export()
            form.finishExport(.failure(WorkspaceError.storage))
            XCTAssertNotNil(state.backup.message)
            XCTAssertNil(state.backup.exportFile)

            state.deviceCopy = Workspace(tasks: [TaskRecord(title: "Another task")])
            form.reviewDeviceTasks()
            XCTAssertTrue(state.reviewDeviceTasks)
            form.addDeviceTasks()
            XCTAssertEqual(model.workspace?.tasks.count, 2)
            XCTAssertNil(state.deviceCopy)
            form.addDeviceTasks()
            XCTAssertEqual(model.workspace?.tasks.count, 2)
        }
    }

    func testDeviceAndAccountActions() async throws {
        let device = UUID().uuidString
        let origin = try XCTUnwrap(URL(string: "https://\(UUID().uuidString).invalid"))
        let defaults = UserDefaults.standard
        let key = "YouDoAccountOrigin"
        let previous = defaults.object(forKey: key)
        defaults.set(origin.absoluteString, forKey: key)
        defer {
            defaults.set(previous, forKey: key)
            try? WorkspaceDatabase.deleteAccount(device)
            try? CredentialStore.clear(origin: origin)
        }

        let model = WorkspaceModel()
        let settings = DataSettings(model: model)
        settings.body.close()
        let state = DataSettingsState()
        let form = DataSettingsForm(state: state, model: model, close: { XCTFail() }, deviceAccount: device)
        let local = Workspace(tasks: [TaskRecord(title: "Device only")])
        try WorkspaceDatabase.open(account: device).save(local)
        await form.loadDeviceTasks()
        XCTAssertNil(state.deviceCopy)

        let account = NativeCredential.Account(id: "7", provider: "test")
        try CredentialStore.save(NativeCredential(token: "fixture", account: account), origin: origin)
        model.configureAccount()
        XCTAssertTrue(model.signedIn)
        await form.loadDeviceTasks()
        XCTAssertEqual(state.deviceCopy, local)

        form.requestDeletion()
        XCTAssertTrue(state.confirmDeletion)
        _ = form.body
        state.deviceCopy = Workspace(groups: [ListGroup(name: "Archived")])
        _ = form.body

        // Busy accounts must ignore additional deletion attempts.
        model.accountBusy = true
        form.deleteAccount()
        await Task.yield()
        XCTAssertFalse(model.hasDeletionRequest)
        model.hasDeletionRequest = true
        model.deletionMessage = "Pending"
        model.error = "Offline"
        state.backup.message = "No backup"
        _ = form.body
        form.checkStatus()
        form.continueDeletion()
        await Task.yield()
        XCTAssertTrue(model.hasDeletionRequest)
        XCTAssertEqual(model.deletionMessage, "Pending")
    }
}
