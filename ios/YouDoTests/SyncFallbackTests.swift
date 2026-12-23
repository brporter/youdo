import CryptoKit
import XCTest
@testable import YouDo

final class SyncFallbackTests: XCTestCase {
    private let baseline = SyncBaseline(generation: UUID(), cursor: "local", through: SyncVersion(1))

    private func emptyReplica() -> SyncReplica {
        SyncReplica(baseline: baseline, nodes: [], metadata: [], actions: [])
    }

    func testDraftProjection() throws {
        var replica = emptyReplica()
        let task = TaskRecord(id: "c", title: "Third")
        let tasks = [TaskRecord(id: "b", title: "Second"), TaskRecord(id: "a", title: "First")]
        replica.nodes = try tasks.map {
            try SyncRow(kind: .task, id: $0.id, version: SyncVersion(1), deleted: false,
                        position: nil, value: SyncValue.encode($0))
        }
        let insert = try SyncEdit(kind: .task, id: task.id, original: nil, desired: SyncValue.encode(task), afterId: "a")
        let move = SyncEdit(kind: .group, id: "missing", original: nil, desired: nil)
        replica.actions = [
            SyncAction(operation: "create", changes: [insert]),
            SyncAction(operation: "moveBefore", changes: [move])
        ]
        let document = replica.document()
        XCTAssertEqual(document["tasks"]?.map { $0["id"].text }, ["a", "c", "b"])
        XCTAssertEqual(document["groups"], [])
        XCTAssertEqual(document["lists"], [])
    }

    func testMissingMetadataKeys() {
        let order = SyncValue.object(["kind": .string("order")])
        let content = SyncValue.object(["kind": .string("content")])
        XCTAssertEqual(AccountSyncStore.metadataKey(order), "order///")
        XCTAssertEqual(AccountSyncStore.metadataKey(content), "content/")
    }

    func testRemovedDuringReorder() throws {
        let original = Workspace(tasks: [TaskRecord(id: "live", title: "Live")])
        let changed = Workspace()
        for kind in [SyncKind.list, .task] {
            let edit = try XCTUnwrap(SyncActions.prepare(.reorder(kind, "gone"),
                before: original, after: changed, replica: emptyReplica()))
            XCTAssertEqual(edit.fields["beforeId"], .null)
            XCTAssertEqual(edit.fields["order"], .array([]))
            XCTAssertEqual(edit.fields[kind == .list ? "groupId" : "listId"], .string(""))
        }
    }

    func testRecurringTaskDisappears() throws {
        let task = TaskRecord(id: "repeat", title: "Exercise", due: "2026-12-16", recurrence: .daily)
        let draft = try XCTUnwrap(SyncActions.prepare(.completion(task.id, .gmt),
            before: Workspace(tasks: [task]), after: Workspace(), replica: emptyReplica()))
        XCTAssertEqual(draft.operation, "completeRecurring")
        XCTAssertEqual(draft.fields["completedAt"], .null)
        let successor = try XCTUnwrap(draft.fields["successorId"]?.text)
        XCTAssertNotNil(UUID(uuidString: successor))
        XCTAssertEqual(draft.changes.count, 1)
    }

    func testEmptyRestoreSelection() throws {
        let task = TaskRecord(id: "selection", title: "Read")
        var draft = try XCTUnwrap(SyncActions.prepare(.transfer("restoreSelection", nil),
            before: Workspace(), after: Workspace(tasks: [task]), replica: emptyReplica()))
        let frozen = try XCTUnwrap(SyncActions.freeze(&draft, replica: emptyReplica()))
        let data = try XCTUnwrap(frozen.body)
        let payload = try JSONDecoder().decode(SyncValue.self, from: data)
        XCTAssertEqual(payload["records"], .array([]))
    }

    func testSingleGuestTaskConflict() throws {
        let original = TaskRecord(id: "shared", title: "Website")
        let guest = TaskRecord(id: original.id, title: "Offline")
        let workspace = Workspace(tasks: [original])
        let incoming = Workspace(tasks: [guest])
        let merged = try workspace.addingGuestWorkspace(incoming)
        XCTAssertEqual(merged.tasks.count, 2)
        XCTAssertEqual(merged.tasks.first, original)
        XCTAssertNotEqual(merged.tasks.last?.id, guest.id)
        XCTAssertEqual(try merged.addingGuestWorkspace(incoming), merged)
    }
}

extension SyncFallbackTests {
    func testNonstandardNonceRejected() throws {
        let key = SymmetricKey(size: .bits256)
        // A custom nonce cannot be represented by CryptoKit's combined format.
        let nonce = try AES.GCM.Nonce(data: Data(repeating: 1, count: 16))
        let box = try AES.GCM.seal(Data("record".utf8), using: key, nonce: nonce)
        XCTAssertThrowsError(try WorkspaceDatabase.combinedPayload(box)) { error in
            guard case WorkspaceError.storage = error else { return XCTFail("Unexpected error: \(error)") }
        }
    }
}
