import CryptoKit
import Foundation
import SQLite3
import XCTest
@testable import YouDo

final class ItemSyncTests: XCTestCase {
    private let generation = UUID(uuidString: "0619fc95-e7dc-4353-b69d-8ffdf2e1a77a")!

    func testCountersAndExplicitNull() throws {
        let decoder = JSONDecoder()
        let encoder = JSONEncoder()
        for malformed in ["-1", "01", "+1", "9223372036854775808"] {
            XCTAssertThrowsError(try decoder.decode(SyncVersion.self, from: encoder.encode(malformed)))
        }
        XCTAssertEqual(try decoder.decode(SyncVersion.self, from: encoder.encode("9007199254740993")).value, 9_007_199_254_740_993)
        let task = TaskRecord(id: "t7", title: "Coffee", completedAt: 1)
        var reopened = task
        reopened.completedAt = nil
        let baseline = SyncBaseline(generation: generation, cursor: "first", through: SyncVersion(42))
        let original = try SyncValue.encode(task)
        let row = SyncRow(kind: .task, id: "t7", version: SyncVersion(42), deleted: false, position: "-100", value: original)
        let replica = SyncReplica(baseline: baseline, nodes: [row], metadata: [], actions: [])
        var action = try XCTUnwrap(SyncActions.prepare(.completion("t7", TimeZone(identifier: "America/Chicago")!),
            before: Workspace(tasks: [task]), after: Workspace(tasks: [reopened]), replica: replica))
        let request = try XCTUnwrap(SyncActions.freeze(&action, replica: replica))
        XCTAssertEqual(request.version, SyncVersion(42))
        XCTAssertEqual(String(data: try XCTUnwrap(request.body), encoding: .utf8), "{\"completedAt\":null}")
    }

    func testSQLiteStagingAndDurableOutbox() throws {
        let file = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString + ".sqlite")
        defer { try? FileManager.default.removeItem(at: file) }
        let key = SymmetricKey(size: .bits256)
        let backing = GuestStore(file: file, key: key)
        let local = AccountSyncStore(backing: backing)
        XCTAssertFalse(try local.isEnabled())
        try local.initialize()
        XCTAssertTrue(try local.isEnabled())
        let task = TaskRecord(id: "t7", title: "Coffee")
        let value = try SyncValue.encode(task)
        let page: SyncValue = .object([
            "mode": .string("snapshot"), "scope": .object(["type": .string("personal")]),
            "readId": .string(UUID().uuidString), "generation": .string(generation.uuidString),
            "pageIndex": .integer(0), "through": .string("42"), "cursor": .string("first"), "nextPage": .null,
            "changes": .array([.object(["kind": .string("task"), "id": .string("t7"), "version": .string("42"),
                                       "position": .string("-1"), "deleted": .bool(false), "value": value])]),
            "metadata": .array([]),
        ])
        let data = try JSONEncoder().encode(page)
        try local.startTraversal()
        try local.stage(0, data: data)
        XCTAssertNil(try local.load().baseline)
        let final = try JSONDecoder().decode(SyncPage.self, from: data)
        try final.checked(after: nil, share: nil, snapshot: true)
        try local.install(final)
        let baseline = try local.load()
        XCTAssertEqual(baseline.baseline?.cursor, "first")
        XCTAssertEqual(try baseline.workspace().tasks, [task])
        var changed = task
        changed.completedAt = 123
        let action = try XCTUnwrap(SyncActions.prepare(.edit(.task, "t7"),
            before: Workspace(tasks: [task]), after: Workspace(tasks: [changed]), replica: baseline))
        var pending = try local.enqueue(action)
        pending.frozen = try SyncActions.freeze(&pending, replica: baseline)
        try local.update(pending)
        let reopened = AccountSyncStore(backing: GuestStore(file: file, key: key))
        XCTAssertEqual(try reopened.load().actions.first?.frozen?.body, pending.frozen?.body)
        XCTAssertEqual(try reopened.load().workspace().tasks, [changed])
        XCTAssertThrowsError(try reopened.remove(pending.sequence, onlyUnsent: pending.id))
        let wrong = AccountSyncStore(backing: GuestStore(file: file, key: SymmetricKey(size: .bits256)))
        XCTAssertThrowsError(try wrong.load())
        try backing.withDatabase { db in
            XCTAssertEqual(sqlite3_exec(db, "UPDATE account_sync SET lookup=randomblob(32) WHERE category=3", nil, nil, nil), SQLITE_OK)
        }
        XCTAssertThrowsError(try reopened.load())
    }
}

private final class ScopedSyncURLProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let client, let url = request.url,
              url.path == "/brporter/api/v2/shares/31/changes",
              URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems == [URLQueryItem(name: "cursor", value: "opaque+/_")],
              request.value(forHTTPHeaderField: "Authorization") == "Bearer test-token",
              request.value(forHTTPHeaderField: "X-YouDo-Account") == "17",
              request.value(forHTTPHeaderField: "Cookie") == nil,
              let response = HTTPURLResponse(url: url, statusCode: 410, httpVersion: "HTTP/1.1",
                                              headerFields: ["Retry-After": "7"])
        else {
            client?.urlProtocol(self, didFailWithError: AccountError.invalidResponse)
            return
        }
        client.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client.urlProtocol(self, didLoad: Data("{\"error\":{\"code\":\"cursor_expired\"}}".utf8))
        client.urlProtocolDidFinishLoading(self)
    }
}

extension ItemSyncTests {
    @MainActor
    func testScopedTransportKeepsDeveloperPrefixAndDecodesErrors() async throws {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [ScopedSyncURLProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        let transport = SyncTransport(origin: URL(string: "https://youdo.example/brporter")!,
                                      credential: NativeCredential(token: "test-token", account: .init(id: "17", provider: "test")),
                                      share: "31", injectedSession: session)
        do {
            _ = try await transport.request(["changes"], query: [URLQueryItem(name: "cursor", value: "opaque+/_")])
            XCTFail("Expected an expired cursor")
        } catch let response as SyncHTTPError {
            XCTAssertEqual(response.status, 410)
            XCTAssertEqual(response.code, "cursor_expired")
            XCTAssertEqual(response.retryAfter, 7)
        }
    }
}
