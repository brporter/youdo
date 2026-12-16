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
            if !snapshot && mode == "expired" { return reject(410, "cursor_expired") }
            let replaced = mode == "new" || (snapshot && ["expired", "generation"].contains(mode))
            let generation = replaced ? Self.replacement : Self.generation
            let paged = mode == "paged" && snapshot
            let first = paged && name == "snapshot"
            var rows: [SyncValue] = []
            if snapshot && !first {
                let task = TaskRecord(id: "task", title: "Coffee")
                rows = [.object([
                    "kind": .string("task"), "id": .string(task.id), "position": .string("1"),
                    "version": .string("1"), "deleted": .bool(false), "value": try! SyncValue.encode(task),
                ])]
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
        case "stale": return reject(412, "version_mismatch")
        case "generation": return reject(409, "generation_changed")
        case "rate": return reject(429, "throttled")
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
