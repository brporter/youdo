import CryptoKit
import Foundation
import XCTest
@testable import YouDo

// The initial snapshot is valid. Mutations get an unstructured error response.
private final class MissingErrorBody: URLProtocol, @unchecked Sendable {
    static let generation = UUID()

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url else { return }
        let page = #"{"mode":"\#(url.lastPathComponent)","scope":{"type":"personal"},"readId":"\#(UUID())","generation":"\#(Self.generation)","through":"1","cursor":"cursor","pageIndex":0,"nextPage":null,"changes":[],"metadata":[]}"#
        let loading = request.httpMethod == "GET"
        let status = loading ? 200 : Int(url.host?.split(separator: ".").first ?? "")!
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data((loading ? page : "unavailable").utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

@MainActor
final class AccountFallbackTests: XCTestCase {
    private let credential = NativeCredential(token: "local", account: .init(id: "1", provider: "example"))

    func testBareHTTPFailures() async throws {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [MissingErrorBody.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        for status in [400, 503] {
            let file = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: file) }
            let store = AccountSyncStore(backing: WorkspaceDatabase(file: file, key: SymmetricKey(size: .bits256)))
            try store.initialize()
            let origin = try XCTUnwrap(URL(string: "https://\(status).invalid"))
            let transport = SyncTransport(origin: origin, credential: credential, injectedSession: session)
            let coordinator = SyncCoordinator(transport: transport, store: store)
            let replica = try await coordinator.sync()
            let task = TaskRecord(id: "draft", title: "Unsent work")
            let change = try XCTUnwrap(SyncActions.prepare(.edit(.task, task.id),
                before: Workspace(), after: Workspace(tasks: [task]), replica: replica))
            _ = try store.enqueue(change)
            let start = Date()
            do {
                _ = try await coordinator.sync()
                XCTAssertEqual(status, 400)
            } catch let error as SyncHTTPError {
                XCTAssertEqual(error.status, 503)
                XCTAssertNil(error.retryAfter)
            }
            let saved = try store.load()
            let action = try XCTUnwrap(saved.actions.first)
            XCTAssertEqual(try saved.workspace().tasks, [task])
            if status == 400 {
                XCTAssertEqual(action.problem, "edit_rejected")
                XCTAssertNil(action.retryDate)
            } else {
                XCTAssertNil(action.problem)
                XCTAssertEqual(action.networkAttempts, 1)
                XCTAssertEqual(action.retries, 0)
                XCTAssertGreaterThan(try XCTUnwrap(action.retryDate), start)
            }
        }
    }

    func testCallbackWithoutQuery() async throws {
        let origin = try XCTUnwrap(URL(string: "https://sample.invalid"))
        let service = AccountService(origin: origin) { _, _, _ in origin.appending(path: "auth/native/complete") }
        do {
            _ = try await service.signIn(provider: "example")
            XCTFail("Missing state accepted")
        } catch AccountError.invalidResponse {}
    }

    func testDefaultTransportFailure() async throws {
        // A temporary file URL cannot send credentials to a network host.
        let origin = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let transport = SyncTransport(origin: origin, credential: credential)
        do {
            _ = try await transport.request(["snapshot"])
            XCTFail("Non-HTTP snapshot accepted")
        } catch is URLError {
        } catch AccountError.invalidResponse {}
    }

    func testCredentialReplacement() throws {
        let origin = try XCTUnwrap(URL(string: "https://\(UUID()).invalid"))
        defer { try? CredentialStore.clear(origin: origin) }
        XCTAssertNil(try CredentialStore.load(origin: origin))
        try CredentialStore.save(credential, origin: origin)
        let replacement = NativeCredential(token: "new", account: credential.account)
        try CredentialStore.save(replacement, origin: origin)
        XCTAssertEqual(try CredentialStore.load(origin: origin)?.token, replacement.token)
        try CredentialStore.clear(origin: origin)
        XCTAssertNil(try CredentialStore.load(origin: origin))
    }
}
