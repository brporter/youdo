import Foundation
import XCTest
@testable import YouDo

final class WorkspaceBackupTests: XCTestCase {
    private let url = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: url.path) { try FileManager.default.removeItem(at: url) }
    }

    func testExportSuccessAndFailures() throws {
        var backup = WorkspaceBackup()
        backup.prepareExport { throw WorkspaceError.invalid }
        XCTAssertNotNil(backup.message)
        XCTAssertNil(backup.exportFile)
        XCTAssertFalse(backup.exporting)
        let bytes = try JSONEncoder().encode(Workspace())
        backup.prepareExport { bytes }
        XCTAssertEqual(backup.exportFile?.data, bytes)
        XCTAssertTrue(backup.exporting)
        XCTAssertNil(backup.message)
        backup.finishExport(.failure(WorkspaceError.storage))
        XCTAssertNotNil(backup.message)
        XCTAssertNil(backup.exportFile)
        backup.prepareExport { bytes }
        backup.finishExport(.success(url))
        XCTAssertFalse(backup.exporting)
        XCTAssertNil(backup.exportFile)
        XCTAssertNil(backup.message)
    }

    func testInvalidAndOversizedBackups() throws {
        var backup = WorkspaceBackup()
        backup.read(.failure(WorkspaceError.storage), itemSync: true)
        XCTAssertNotNil(backup.message)
        let invalid = Workspace(tasks: [TaskRecord(title: " ")])
        for bytes in [Data(), Data("{".utf8), try JSONEncoder().encode(invalid)] {
            try bytes.write(to: url)
            backup.read(.success(url), itemSync: false)
            XCTAssertNil(backup.imported)
            XCTAssertNil(backup.importedRaw)
            XCTAssertNotNil(backup.message)
        }
        var bytes = try JSONEncoder().encode(Workspace())
        bytes.append(Data(repeating: 32, count: 2_100_000 - bytes.count))
        try bytes.write(to: url)
        backup.read(.success(url), itemSync: false)
        XCTAssertEqual(backup.imported, Workspace())
        XCTAssertNil(backup.importedRaw)
        backup.cancelImport()
        bytes.append(32)
        try bytes.write(to: url)
        backup.read(.success(url), itemSync: false)
        XCTAssertNil(backup.imported)
        XCTAssertNotNil(backup.message)
        backup.read(.success(url), itemSync: true)
        XCTAssertEqual(backup.imported, Workspace())
        XCTAssertNotNil(backup.importedRaw)
        XCTAssertNil(backup.message)
        backup.cancelImport()
        XCTAssertNil(backup.importedRaw)
    }

    @MainActor
    func testReviewUntilSuccessfulImport() async throws {
        let incoming = Workspace(tasks: [TaskRecord(title: "Imported")])
        try JSONEncoder().encode(incoming).write(to: url)
        var backup = WorkspaceBackup()
        let model = WorkspaceModel()
        backup.read(.success(url), itemSync: true)
        backup.acceptImport(into: model)
        XCTAssertEqual(backup.imported, incoming)
        let defaults = UserDefaults.standard
        let key = "YouDoUITestStore"
        let old = defaults.object(forKey: key)
        let id = UUID().uuidString
        defaults.set(id, forKey: key)
        defer {
            defaults.set(old, forKey: key)
            try? GuestStore.deleteAccount("ui-test-" + id)
        }
        model.open()
        backup.acceptImport(into: model)
        XCTAssertEqual(model.workspace, incoming)
        XCTAssertNil(backup.imported)
        XCTAssertNil(backup.importedRaw)
        XCTAssertEqual(backup.message, "Workspace imported.")
    }
}
