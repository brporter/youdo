import CryptoKit
import Foundation
import SQLite3
import XCTest
@testable import YouDo

final class SyncStorageTests: XCTestCase {
    private let generation = UUID()
    private let read = UUID()

    private func backing() throws -> WorkspaceDatabase {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        addTeardownBlock { try FileManager.default.removeItem(at: directory) }
        return WorkspaceDatabase(file: directory.appending(path: "test.sqlite"), key: SymmetricKey(size: .bits256))
    }

    private func run(_ sql: String, in store: WorkspaceDatabase) throws {
        try store.withDatabase { db in
            XCTAssertEqual(sqlite3_exec(db, sql, nil, nil, nil), SQLITE_OK)
        }
    }

    func testEncryptedGuestUpsert() throws {
        let store = try backing()
        XCTAssertEqual(try store.load(), Workspace())
        try run("CREATE TABLE other (id INTEGER)", in: store)
        XCTAssertEqual(try store.load(), Workspace())
        let task = TaskRecord(id: "t", title: "Private shopping list")
        let value = Workspace(tasks: [task])
        try store.save(value)
        XCTAssertNil(try Data(contentsOf: store.file).range(of: Data(task.title.utf8)))
        XCTAssertThrowsError(try WorkspaceDatabase(file: store.file, key: SymmetricKey(size: .bits256)).load())
        XCTAssertThrowsError(try store.save(Workspace(tasks: [task, task])))
        XCTAssertEqual(try store.load(), value)
        try store.save(Workspace())
        XCTAssertEqual(try store.load(), Workspace())
        try run("DELETE FROM guest_workspace", in: store)
        XCTAssertThrowsError(try store.load())
        XCTAssertThrowsError(try WorkspaceDatabase.deleteAccount("guest"))
    }

    func testIncompatibleGuestSchema() throws {
        let store = try backing()
        try run("CREATE TABLE guest_workspace (id INTEGER PRIMARY KEY)", in: store)
        XCTAssertThrowsError(try store.load())
        XCTAssertThrowsError(try store.save(Workspace()))
        let badFile = WorkspaceDatabase(file: store.file.deletingLastPathComponent(), key: store.key)
        XCTAssertThrowsError(try badFile.save(Workspace()))
    }

    func testCorruptGuestDatabase() throws {
        let store = try backing()
        let damaged = Data(repeating: 0x41, count: 4096)
        try damaged.write(to: store.file)
        XCTAssertThrowsError(try store.load())
        XCTAssertThrowsError(try store.save(Workspace()))
        XCTAssertEqual(try Data(contentsOf: store.file), damaged)
    }

    #if os(iOS)
    func testMissingAccountKey() throws {
        let account = UUID().uuidString
        defer { try? WorkspaceDatabase.deleteAccount(account) }
        let store = try WorkspaceDatabase.open(account: account)
        let items = AccountSyncStore(backing: store)
        try items.initialize()
        let pending = try items.enqueue(SyncAction(operation: "create", changes: []))

        let entry = KeychainEntry(service: "com.getyoudo.workspace", account: "device-key-" + account)
        try entry.clear()
        XCTAssertThrowsError(try WorkspaceDatabase.open(account: account))
        XCTAssertNil(try entry.read())
        XCTAssertEqual(try items.load().actions.first?.id, pending.id)
    }

    func testAccountSidecars() throws {
        let account = UUID().uuidString
        defer { try? WorkspaceDatabase.deleteAccount(account) }
        let backing = try WorkspaceDatabase.open(account: account)
        let items = AccountSyncStore(backing: backing)
        try items.initialize()
        let pending = try items.enqueue(SyncAction(operation: "create", changes: []))

        let reopened = AccountSyncStore(backing: try WorkspaceDatabase.open(account: account))
        XCTAssertEqual(try reopened.load().actions.first?.id, pending.id)
        let sidecars = ["-wal", "-shm", "-journal"].map { URL(fileURLWithPath: backing.file.path + $0) }
        for sidecar in sidecars { try Data().write(to: sidecar) }
        try WorkspaceDatabase.deleteAccount(account)
        for file in [backing.file] + sidecars {
            XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
        }
        let newStore = try WorkspaceDatabase.open(account: account)
        XCTAssertNotEqual(newStore.key, backing.key)
    }
    #endif

    private func page(mode: String = "snapshot", changes: [SyncRow] = [], metadata: [SyncValue] = [],
                      cursor: String? = "cursor", index: Int64 = 0) throws -> (SyncPage, Data) {
        let value: SyncValue = .object([
            "mode": .string(mode), "scope": .object(["type": .string("personal")]),
            "readId": .string(read.uuidString), "generation": .string(generation.uuidString),
            "through": .string("23"), "cursor": cursor.map(SyncValue.string) ?? .null,
            "nextPage": cursor == nil ? .string("second") : .null, "pageIndex": .integer(index),
            "changes": try SyncValue.encode(changes), "metadata": .array(metadata),
        ])
        let raw = try JSONEncoder().encode(value)
        return (try JSONDecoder().decode(SyncPage.self, from: raw), raw)
    }

    func testReplayAndMissingAnchor() {
        let task = SyncValue.object(["id": .string("a")])
        let next = SyncValue.object(["id": .string("b")])
        let insert = SyncEdit(kind: .task, id: "a", original: nil, desired: task)
        let anchored = SyncEdit(kind: .task, id: "b", original: nil, desired: next, afterId: "missing")
        let batch = SyncAction(operation: "mergeGuest", changes: [insert])
        let restore = SyncAction(operation: "restoreTask", changes: [anchored])

        let replica = SyncReplica(baseline: nil, nodes: [], metadata: [], actions: [batch, batch, restore])
        XCTAssertEqual(replica.document()["tasks"], [task, next])
    }

    func testMissingFirstPage() throws {
        let store = AccountSyncStore(backing: try backing())
        try store.initialize()
        let (final, raw) = try page()

        try store.stage(1, data: raw)
        XCTAssertThrowsError(try store.install(final))
        XCTAssertNil(try store.load().baseline)
    }

    func testInvalidDeltaRollsBack() throws {
        let store = AccountSyncStore(backing: try backing())
        try store.initialize()
        let row = SyncRow(kind: .task, id: "t", version: SyncVersion(2),
                          deleted: false, position: "1", value: .object(["id": .string("t")]))
        let (delta, raw) = try page(mode: "changes", changes: [row])
        try store.stage(0, data: raw)

        XCTAssertThrowsError(try store.install(delta))
        XCTAssertNil(try store.load().baseline)
    }

    func testTraversalRollback() throws {
        let store = AccountSyncStore(backing: try backing())
        try store.initialize()
        let pending = try store.enqueue(SyncAction(generation: UUID(), operation: "patch", changes: []))
        let received = SyncReceipt(mutationId: UUID(), committedThrough: SyncVersion(23), affected: [])
        _ = try store.enqueue(SyncAction(operation: "create", changes: [], receipt: received))
        let (first, raw) = try page(cursor: nil)
        let (last, end) = try page(index: 1)
        try store.stage(0, data: raw)
        XCTAssertThrowsError(try store.install(first))
        XCTAssertThrowsError(try store.install(last))
        try store.stage(1, data: end)
        XCTAssertNil(try store.load().baseline)
        XCTAssertEqual(try store.load().actions.count, 2)
        try store.install(last)
        let replica = try store.load()
        XCTAssertEqual(replica.baseline?.cursor, "cursor")
        XCTAssertEqual(replica.actions.map(\.sequence), [pending.sequence])
        XCTAssertEqual(replica.actions.last?.problem, "generation_changed")
        XCTAssertThrowsError(try store.remove(pending.sequence, onlyUnsent: UUID()))
        try store.remove(pending.sequence, onlyUnsent: pending.id)
        XCTAssertTrue(try store.load().actions.isEmpty)
        try store.discardPending()
        XCTAssertTrue(try store.load().actions.isEmpty)
    }

    func testScopedTombstones() throws {
        let personal = AccountSyncStore(backing: try backing())
        let share = AccountSyncStore(backing: personal.backing, scope: "share")
        try personal.initialize()
        try share.initialize()
        let content: SyncValue = .object(["kind": .string("content"), "listId": .string("l"), "version": .string("5")])
        func order(_ collection: String, _ id: String, _ section: String) -> SyncValue {
            .object(["kind": .string("order"), "collection": .string(collection),
                     "scopeId": .string(id), "section": .string(section)])
        }
        let metadata = [content, order("tasks", "l", "open"), order("tasks", "l", "done"), order("lists", "g", "all")]
        let rows = [SyncKind.group, .list].map {
            SyncRow(kind: $0, id: $0 == .group ? "g" : "l", version: SyncVersion(1),
                    deleted: false, position: "1", value: .object([:]))
        }
        let (snapshot, data) = try page(changes: rows, metadata: metadata)
        try share.stage(0, data: data)
        try share.install(snapshot)
        XCTAssertEqual(try share.load().metadataVersion("content/l"), SyncVersion(5))
        XCTAssertTrue(try personal.load().nodes.isEmpty)
        let deleted = rows.map { SyncRow(kind: $0.kind, id: $0.id, version: SyncVersion(2),
                                         deleted: true, position: nil, value: nil) }
        let (page, changes) = try page(mode: "changes", changes: deleted)
        try share.stage(0, data: changes)
        try share.install(page)
        let removed = try share.load()
        XCTAssertTrue(removed.nodes.isEmpty)
        XCTAssertTrue(removed.metadata.isEmpty)
        XCTAssertEqual(removed.tombstones.map(\.id).sorted(), ["g", "l"])
        try share.stage(0, data: data)
        try share.install(snapshot)
        XCTAssertTrue(try share.load().tombstones.isEmpty)
    }

    func testSQLiteRollback() throws {
        let local = AccountSyncStore(backing: try backing())
        try local.initialize()
        try run("CREATE TRIGGER reject BEFORE INSERT ON account_sync BEGIN SELECT RAISE(ABORT,'full'); END",
                in: local.backing)
        XCTAssertThrowsError(try local.enqueue(SyncAction(operation: "create", changes: [])))
        XCTAssertTrue(try local.load().actions.isEmpty)
    }
}
