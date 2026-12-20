import CryptoKit
import Foundation
import XCTest
@testable import YouDo

// Each URL selects one deterministic server behavior. No global response queue.
private final class ReplicaProtocol: URLProtocol, @unchecked Sendable {
    static let generation = UUID()
    static let replacement = UUID()
    static let read = UUID()
    static let upload = UUID()
    private static let gone = 410
    static let tooManyRequests = 429

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    private func reply(_ status: Int, _ value: SyncValue) {
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil,
                                       headerFields: ["Retry-After": "90"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: try! JSONEncoder().encode(value))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func reject(_ status: Int, _ code: String) {
        reply(status, .object(["error": .object(["code": .string(code)])]))
    }

    override func startLoading() {
        let url = request.url!
        let mode = url.host!.components(separatedBy: ".")[0]
        let name = url.lastPathComponent
        if request.httpMethod == "GET" {
            let snapshot = name != "changes"
            if !snapshot && mode == "expired" { return reject(Self.gone, "cursor_expired") }
            let replaced = mode == "new" || (snapshot && ["expired", "generation"].contains(mode))
            let generation = replaced ? Self.replacement : Self.generation
            let paged = mode == "paged" && snapshot
            let first = paged && name == "snapshot"
            var rows: [SyncValue] = []
            if snapshot && !first {
                let task = TaskRecord(id: "task", title: "Coffee", listId: mode == "rename" ? "books" : "inbox")
                rows = [.object([
                    "kind": .string("task"), "id": .string(task.id), "position": .string("1"),
                    "version": .string("1"), "deleted": .bool(false), "value": try! SyncValue.encode(task),
                ])]
                if mode == "rename" {
                    let list = TaskList(id: "books", name: "Books")
                    rows.append(.object([
                        "kind": .string("list"), "id": .string(list.id), "position": .string("1"),
                        "version": .string("2"), "deleted": .bool(false), "value": try! SyncValue.encode(list),
                    ]))
                }
            }
            if mode == "listcollision" && !snapshot {
                let list = TaskList(id: "books", name: "Shared")
                rows = [.object(["kind": .string("list"), "id": .string(list.id), "position": .string("1"),
                                 "version": .string("2"), "deleted": .bool(false), "value": try! .encode(list)])]
            }
            if mode == "collision" && !snapshot {
                let task = TaskRecord(id: "read", title: "Remote")
                rows = [.object(["kind": .string("task"), "id": .string(task.id), "position": .string("1"),
                                 "version": .string("2"), "deleted": .bool(false), "value": try! .encode(task)])]
            }
            return reply(200, .object([
                "mode": .string(snapshot ? "snapshot" : "changes"), "scope": .object(["type": .string("personal")]),
                "generation": .string(generation.uuidString), "readId": .string(Self.read.uuidString),
                "pageIndex": .integer(paged && !first ? 1 : 0), "through": .string("2"),
                "changes": .array(rows), "metadata": .array([]), "cursor": first ? .null : .string("cursor"),
                "nextPage": first ? .string("page2") : .null,
            ]))
        }

        switch mode {
        case "expires" where name == "uploads": return reject(Self.gone, "upload_expired")
        case "collision", "listcollision": return reject(409, "structural_conflict")
        case "resume" where name == "commit": return reject(Self.gone, "upload_expired")
        case "resume": return reject(Self.tooManyRequests, "throttled")
        case "head": return reject(409, "structural_conflict")
        case "stale": return reject(412, "version_mismatch")
        case "generation": return reject(409, "generation_changed")
        case "rate": return reject(Self.tooManyRequests, "throttled")
        case "login": return reject(401, "unauthorized")
        default: break
        }
        if name == "uploads" {
            return reply(201, .object(["uploadId": .string(Self.upload.uuidString)]))
        }
        if url.path.contains("/parts/") {
            guard request.value(forHTTPHeaderField: "Content-Type") == "application/octet-stream",
                  request.httpMethod == "PUT" else { return reject(400, "bad_part") }
            return reply(200, .object([:]))
        }
        guard let mutation = request.value(forHTTPHeaderField: "Idempotency-Key") else {
            return reject(400, "missing_key")
        }
        reply(200, .object(["mutationId": .string(mutation), "committedThrough": .string("2"), "affected": .array([])]))
    }
}

@MainActor
final class SyncCoordinatorTests: XCTestCase {
    private func store() throws -> AccountSyncStore {
        let url = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString + ".sqlite")
        addTeardownBlock { try FileManager.default.removeItem(at: url) }
        let local = AccountSyncStore(backing: GuestStore(file: url, key: SymmetricKey(size: .bits256)))
        try local.initialize()
        return local
    }

    private func coordinator(_ mode: String, _ local: AccountSyncStore, legacy: AccountCache? = nil) -> SyncCoordinator {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ReplicaProtocol.self]
        let session = URLSession(configuration: config)
        addTeardownBlock { session.invalidateAndCancel() }
        let origin = URL(string: "https://\(mode).invalid")!
        let token = NativeCredential(token: "test", account: .init(id: "10", provider: "fixture"))
        return SyncCoordinator(transport: SyncTransport(origin: origin, credential: token, injectedSession: session),
                               store: local, legacy: legacy)
    }

    @discardableResult
    private func enqueuePatch(_ local: AccountSyncStore, title: String = "Tea") throws -> SyncAction {
        let replica = try local.load()
        let before = try replica.workspace()
        var after = before
        after.tasks[0].title = title
        let patch = try XCTUnwrap(SyncActions.prepare(.edit(.task, "task"), before: before, after: after, replica: replica))
        return try local.enqueue(patch)
    }

    func testPageTraversalThenRefreshesExpiredOrChangedGeneration() async throws {
        for recovery in ["expired", "new"] {
            let local = try store()
            let (initial, workspace) = try await coordinator("paged", local).syncProjection()
            XCTAssertEqual(initial.baseline?.generation, ReplicaProtocol.generation)
            XCTAssertEqual(workspace?.tasks.first?.title, "Coffee")
            let recovered = try await coordinator(recovery, local).sync()
            XCTAssertEqual(recovered.baseline?.generation, ReplicaProtocol.replacement)
            XCTAssertEqual(try recovered.workspace(), workspace)
        }
    }

    func testLegacyMigrationSendsPendingActionAndRemovesAcknowledgedWork() async throws {
        let local = try store()
        let base = Workspace(tasks: [TaskRecord(id: "task", title: "Coffee")])
        let legacy = AccountCache(revision: 1, base: base, workspace: Workspace(tasks: [TaskRecord(id: "task", title: "Tea")]))
        let current = try await coordinator("ok", local, legacy: legacy).sync()
        XCTAssertTrue(current.actions.isEmpty)
        XCTAssertEqual(current.baseline?.through, SyncVersion(2))
        let next = try enqueuePatch(local)
        XCTAssertEqual(next.sequence, 1)
        let acknowledged = try await coordinator("ok", local).sync()
        XCTAssertTrue(acknowledged.actions.isEmpty)
    }

    func testSyncBatchStopsAfterSixteenIdempotentCreatesAndKeepsConflictForReview() async throws {
        let local = try store()
        let client = coordinator("ok", local)
        let replica = try await client.sync()
        var current = try replica.workspace()
        for _ in 0..<16 {
            let duplicate = try XCTUnwrap(SyncActions.prepare(.edit(.task, "task"), before: Workspace(),
                                                             after: current, replica: replica))
            _ = try local.enqueue(duplicate)
        }
        current.tasks[0].title = "Conflict"
        let conflict = try XCTUnwrap(SyncActions.prepare(.edit(.task, "task"), before: Workspace(),
                                                        after: current, replica: replica))
        _ = try local.enqueue(conflict)
        let first = try await client.sync()
        XCTAssertEqual(first.actions.map(\.id), [conflict.id])
        XCTAssertNil(first.actions.first?.problem)
        let second = try await client.sync()
        XCTAssertEqual(second.actions.first?.problem, "already_exists")
        XCTAssertNil(second.actions.first?.frozen)
    }

    func testPreconditionRetryBoundAndBlockedEdits() async throws {
        let local = try store()
        _ = try await coordinator("ok", local).sync()
        let draft = try enqueuePatch(local)
        _ = try enqueuePatch(local, title: "Water")
        let result = try await coordinator("stale", local).sync()
        XCTAssertEqual(result.actions.count, 2)
        XCTAssertEqual(result.actions[0].problem, "version_mismatch")
        XCTAssertNotEqual(result.actions[0].id, draft.id)
        XCTAssertEqual(result.actions[0].retries, 2)
        XCTAssertNil(result.actions[1].frozen)
    }

    func testGenerationRejectionRetainsActionForReview() async throws {
        let local = try store()
        _ = try await coordinator("ok", local).sync()
        _ = try enqueuePatch(local)
        let result = try await coordinator("generation", local).sync()
        XCTAssertEqual(result.actions.first?.problem, "generation_changed")
        XCTAssertEqual(result.baseline?.generation, ReplicaProtocol.replacement)
    }

    func testThrottledWritesRespectRetryAfterAndUnauthorizedDoesNotRetry() async throws {
        for mode in ["rate", "login"] {
            let local = try store()
            _ = try await coordinator("ok", local).sync()
            let action = try enqueuePatch(local)
            let start = Date()
            do {
                _ = try await coordinator(mode, local).sync()
                XCTFail("Expected an HTTP failure")
            } catch let error as SyncHTTPError {
                XCTAssertEqual(error.status, mode == "rate" ? 429 : 401)
            }
            let pending = try XCTUnwrap(local.load().actions.first)
            XCTAssertEqual(pending.id, action.id)
            XCTAssertNotNil(pending.frozen)
            if mode == "rate" {
                XCTAssertGreaterThanOrEqual(try XCTUnwrap(pending.retryDate).timeIntervalSince(start), 90)
                let delayed = try await coordinator("ok", local).sync()
                XCTAssertEqual(delayed.actions.first?.id, action.id)
            } else {
                XCTAssertNil(pending.retryDate)
                XCTAssertEqual(pending.retries, 0)
            }
        }
    }

    func testUploadsAndResumesCommitFromPersistedId() async throws {
        let local = try store()
        let client = coordinator("ok", local)
        let base = try await client.sync()
        let before = try base.workspace()
        var after = before
        after.tasks.append(TaskRecord(id: "new", title: "Import"))
        for resume in [false, true] {
            var action = try XCTUnwrap(SyncActions.prepare(.transfer("mergeBackup", nil), before: before, after: after, replica: base))
            if resume {
                action.frozen = try SyncActions.freeze(&action, replica: base)
                action.frozen?.upload?.uploadId = ReplicaProtocol.upload
            }
            _ = try local.enqueue(action)
            let result = try await client.sync()
            XCTAssertTrue(result.actions.isEmpty)
        }
    }
}

extension SyncCoordinatorTests {
    func testCancelledProjection() async throws {
        var delivered = false
        let model = WorkspaceModel(checkSyncCancellation: {
            delivered = true
            throw CancellationError()
        })
        let original = Workspace(tasks: [TaskRecord(title: "Local")])
        model.workspace = original
        let local = try store()
        await model.syncItems(coordinator("normal", local))
        XCTAssertTrue(delivered)
        XCTAssertEqual(model.workspace, original)
        XCTAssertNil(model.accountIssue)
    }
}

extension SyncCoordinatorTests {
    private func queueBundle(_ local: AccountSyncStore) async throws {
        let client = coordinator("ok", local)
        let initial = try await client.sync()
        let list = TaskList(id: "books", name: "Books")
        let task = TaskRecord(id: "read", title: "Read", listId: list.id)
        let parent = Workspace(lists: [list])
        let child = Workspace(tasks: [task], lists: [list])
        let first = try XCTUnwrap(SyncActions.prepare(.edit(.list, list.id), before: Workspace(), after: parent, replica: initial))
        let second = try XCTUnwrap(SyncActions.prepare(.edit(.task, task.id), before: parent, after: child, replica: initial))
        _ = try local.enqueue(first)
        _ = try local.enqueue(second)
    }

    func testRenameAllowsTaskEdit() async throws {
        let local = try store()
        let client = coordinator("rename", local)
        _ = try await client.sync()
        let list = TaskList(id: "books", name: "Books")
        let edit = SyncEdit(kind: .list, id: list.id, original: try .encode(list),
                            desired: try .encode(TaskList(id: list.id, name: "Reading")))
        let rename = try local.enqueue(SyncAction(operation: "patch", changes: [edit], problem: "field_conflict"))
        _ = try enqueuePatch(local)

        let result = try await client.sync()
        XCTAssertEqual(result.actions.map(\.id), [rename.id])
    }

    func testExpiredBundleRestarts() async throws {
        let local = try store()
        try await queueBundle(local)
        let replica = try local.load()
        var saved = try XCTUnwrap(replica.actions.first)
        let children = SyncActions.bundleTasks(&saved, replica: replica)
        saved.frozen = try SyncActions.freeze(&saved, replica: replica)
        saved.frozen?.upload?.uploadId = ReplicaProtocol.upload
        saved.generation = replica.baseline?.generation
        try local.update(saved, absorbing: children)

        // Stop the replacement upload at its start so we can inspect the saved keys.
        do {
            _ = try await coordinator("resume", local).sync()
            XCTFail("Expected throttling on restart")
        } catch let error as SyncHTTPError {
            XCTAssertEqual(error.status, ReplicaProtocol.tooManyRequests)
        }
        let retry = try XCTUnwrap(local.load().actions.first)
        XCTAssertNil(retry.problem)
        XCTAssertNil(retry.headRetries)
        XCTAssertNil(retry.frozen?.upload?.uploadId)
        XCTAssertNotEqual(retry.id, saved.id)
        XCTAssertNotEqual(retry.frozen?.upload?.start, saved.frozen?.upload?.start)
        XCTAssertNotEqual(retry.frozen?.upload?.parts, saved.frozen?.upload?.parts)
        XCTAssertEqual(retry.frozen?.body, saved.frozen?.body)
    }

    func testRepeatedExpiry() async throws {
        let local = try store()
        try await queueBundle(local)
        try enqueuePatch(local)
        let saved = try await coordinator("expires", local).sync()
        XCTAssertEqual(saved.actions.count, 1)
        XCTAssertNil(saved.nextUpload)
        XCTAssertNil(saved.actions.first?.headRetries)
    }

    func testListCollision() async throws {
        let local = try store()
        try await queueBundle(local)
        let blocked = try await coordinator("listcollision", local).sync()
        let failed = try XCTUnwrap(blocked.actions.first)
        XCTAssertEqual(failed.problem, "already_exists")

        let task = TaskRecord(id: "late", title: "Private", listId: "books")
        let edit = SyncEdit(kind: .task, id: task.id, original: nil, desired: try .encode(task))
        _ = try local.enqueue(SyncAction(operation: "create", changes: [edit]))
        try local.discardBundle(failed)

        let recovered = try local.load()
        XCTAssertEqual(try recovered.workspace().lists.first?.name, "Shared")
        XCTAssertEqual(recovered.nextUpload?.changes.first?.desired?["listId"].text, "inbox")
    }

    func testBundleCollision() async throws {
        let local = try store()
        try await queueBundle(local)
        let replica = try local.load()
        let before = try replica.workspace()
        var after = before
        let index = try XCTUnwrap(after.tasks.firstIndex { $0.id == "read" })
        after.tasks[index].priority = true
        let patch = try XCTUnwrap(SyncActions.prepare(.edit(.task, "read"), before: before, after: after, replica: replica))
        _ = try local.enqueue(patch)

        let saved = try await coordinator("collision", local).sync()
        let failed = try XCTUnwrap(saved.actions.first)
        XCTAssertNil(failed.headRetries)
        XCTAssertEqual(failed.problem, "already_exists")
        XCTAssertFalse(SyncCoordinator.canRetryBundle(failed))

        try local.discardBundle(failed)
        let recovered = try local.load()
        XCTAssertTrue(recovered.actions.isEmpty)
        XCTAssertEqual(try recovered.workspace().tasks.first { $0.id == "read" }, TaskRecord(id: "read", title: "Remote"))
    }

    func testPendingListAnchor() async throws {
        let local = try store()
        try await queueBundle(local)
        let blocked = try await coordinator("head", local).sync()
        let bundle = try XCTUnwrap(blocked.actions.first)
        let list = try SyncValue.encode(TaskList(id: "old", name: "Old"))
        let edit = SyncEdit(kind: .list, id: "old", original: list, desired: list)
        let move = SyncAction(operation: "moveBefore", changes: [edit], fields: ["beforeId": .string("books")])
        _ = try local.enqueue(move)
        XCTAssertNil(try local.load().nextUpload)

        try local.discardBundle(bundle)
        XCTAssertTrue(try local.load().actions.isEmpty)
    }

    func testEmptyDestination() async throws {
        let local = try store()
        try await queueBundle(local)
        let blocked = try await coordinator("head", local).sync()
        let bundle = try XCTUnwrap(blocked.actions.first)
        let list = TaskList(id: "old", name: "Old")
        let edit = SyncEdit(kind: .list, id: list.id, original: try .encode(list), desired: nil)
        _ = try local.enqueue(SyncAction(operation: "removeList", changes: [edit], fields: ["destinationId": .string("books")]))
        XCTAssertNil(try local.load().nextUpload)
        try local.discardBundle(bundle)
        XCTAssertEqual(try local.load().nextUpload?.fields["destinationId"], .string("inbox"))
    }

    func testBundleHeadConflict() async throws {
        let local = try store()
        try await queueBundle(local)
        var first = try XCTUnwrap(local.load().actions.first)
        first.retries = 2
        try local.update(first)

        let blocked = try await coordinator("head", local).sync()
        XCTAssertNotEqual(blocked.actions.first?.id, first.id)
        XCTAssertEqual(blocked.actions.count, 1)
        XCTAssertEqual(blocked.actions.first?.retries, 2)
        XCTAssertEqual(blocked.actions.first?.headRetries, 2)
        XCTAssertEqual(blocked.actions.first?.problem, "structural_conflict")
        XCTAssertEqual(blocked.actions.first?.changes.map(\.id), ["books", "read"])
        XCTAssertEqual(try blocked.workspace().lists, [TaskList(id: "books", name: "Books")])
    }

    func testDiscardWithFrozenPatch() async throws {
        let local = try store()
        try await queueBundle(local)
        let blocked = try await coordinator("head", local).sync()
        let bundle = try XCTUnwrap(blocked.actions.first)
        let task = TaskRecord(id: "late", title: "Later", listId: "books")
        let edit = SyncEdit(kind: .task, id: task.id, original: nil, desired: try .encode(task))
        _ = try local.enqueue(SyncAction(operation: "create", changes: [edit]))
        let before = try local.load().workspace()
        let after = Workspace(tasks: before.tasks.filter { $0.listId != "books" })
        let removal = try XCTUnwrap(SyncActions.prepare(.removeList("books", nil), before: before,
                                                       after: after, replica: blocked))
        _ = try local.enqueue(removal)
        var patch = try enqueuePatch(local)
        patch.frozen = try SyncActions.freeze(&patch, replica: local.load())
        try local.update(patch)

        try local.discardBundle(bundle)
        let saved = try local.load()
        XCTAssertEqual(saved.actions.first { $0.id == patch.id }?.sequence, patch.sequence)
        XCTAssertEqual(try saved.workspace().tasks.map(\.title), ["Tea"])
    }

    func testBundleDiscardRollback() async throws {
        let local = try store()
        try await queueBundle(local)
        let blocked = try await coordinator("head", local).sync()
        let bundle = try XCTUnwrap(blocked.actions.first)
        let patch = try enqueuePatch(local)
        let task = TaskRecord(id: "late", title: "Later", listId: "books")
        let edit = SyncEdit(kind: .task, id: task.id, original: nil, desired: try SyncValue.encode(task))
        let later = try local.enqueue(SyncAction(operation: "create", changes: [edit]))

        // A failed validation must restore both the list and the task's original destination.
        let invalid = TaskRecord(id: "invalid", title: "Missing list", listId: "missing")
        let orphan = SyncEdit(kind: .task, id: invalid.id, original: nil, desired: try SyncValue.encode(invalid))
        let bad = try local.enqueue(SyncAction(operation: "create", changes: [orphan]))
        XCTAssertThrowsError(try local.discardBundle(bundle))
        try local.remove(bad.sequence)
        let restored = try local.load()
        XCTAssertEqual(restored.actions.map(\.id), [bundle.id, patch.id, later.id])
        XCTAssertEqual(try restored.workspace().tasks.last?.listId, "books")

        try local.discardBundle(bundle)
        let saved = try local.load()
        XCTAssertEqual(saved.actions.map(\.id), [patch.id, later.id])
        XCTAssertEqual(try saved.workspace().tasks.map(\.listId), ["inbox", "inbox"])
    }

    func testListCreationBundle() async throws {
        let local = try store()
        let client = coordinator("rate", local)
        let initial = try await client.sync()
        let list = TaskList(id: "newlist", name: "Groceries")
        let groceries = ["tea", "coffee"].map { TaskRecord(id: $0, title: $0, listId: list.id) }
        var workspace = try initial.workspace()
        func queue(_ kind: SyncKind, _ id: String, _ edit: (inout Workspace) -> Void) throws {
            let before = workspace
            edit(&workspace)
            let action = try XCTUnwrap(SyncActions.prepare(.edit(kind, id), before: before, after: workspace, replica: initial))
            _ = try local.enqueue(action)
        }

        try queue(.list, list.id) { $0.lists.append(list) }
        try queue(.task, "tea") { $0.tasks.append(groceries[0]) }
        try queue(.task, "other") { $0.tasks.append(TaskRecord(id: "other", title: "Inbox")) }
        try queue(.task, "coffee") { $0.tasks.append(groceries[1]) }
        do {
            _ = try await client.sync()
            XCTFail("Expected throttling")
        } catch let error as SyncHTTPError {
            XCTAssertEqual(error.status, ReplicaProtocol.tooManyRequests)
        }

        let restored = try AccountSyncStore(backing: local.backing).load()
        XCTAssertEqual(restored.actions.count, 3)
        let bundle = try XCTUnwrap(restored.actions.first)
        XCTAssertEqual(bundle.changes.map(\.id), ["newlist", "tea"])
        XCTAssertEqual(bundle.frozen?.upload?.operation, "mergeBackup")
        let body = try XCTUnwrap(bundle.frozen?.body)
        let payload = try JSONDecoder().decode(Workspace.self, from: body)
        XCTAssertEqual(payload, Workspace(tasks: [groceries[0]], lists: [list]))
        XCTAssertEqual(try restored.workspace(), workspace)

        // A new child waits for its parent. Unrelated Inbox work can proceed.
        try queue(.task, "late") { $0.tasks.append(TaskRecord(id: "late", title: "Milk", listId: list.id)) }
        let retry = coordinator("ok", local)
        let blocked = try await retry.sync()
        XCTAssertEqual(blocked.actions.map(\.id).first, bundle.id)
        XCTAssertEqual(blocked.actions.count, 3)
        XCTAssertNil(blocked.actions.last?.frozen)
        var due = bundle
        due.retryDate = nil
        try local.update(due)
        let finished = try await retry.sync()
        XCTAssertTrue(finished.actions.isEmpty)
    }
}
