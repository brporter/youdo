import Foundation
import Network
import XCTest
@testable import YouDo

// AccountService creates an ephemeral session for each request. Bind only to
// loopback so the real request path and headers can be verified offline.
private enum AccountFixture {
    static func respond(_ connection: NWConnection, received: Data = Data(),
                        handler: @escaping @Sendable (String) -> (Int, String)) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { bytes, _, _, _ in
            guard let bytes, !bytes.isEmpty else { return connection.cancel() }
            let data = received + bytes
            let request = String(decoding: data, as: UTF8.self)
            guard let boundary = request.range(of: "\r\n\r\n") else {
                return respond(connection, received: data, handler: handler)
            }
            let headers = request[..<boundary.lowerBound].lowercased()
            let length = headers.components(separatedBy: "\r\n")
                .first { $0.hasPrefix("content-length: ") }
                .flatMap { Int($0.dropFirst("content-length: ".count)) } ?? 0
            guard request[boundary.upperBound...].utf8.count >= length else {
                return respond(connection, received: data, handler: handler)
            }
            let (status, body) = handler(request)
            let response = "HTTP/1.1 \(status) Fixture\r\nContent-Length: \(body.utf8.count)\r\nConnection: close\r\n\r\n" + body
            connection.send(content: Data(response.utf8), completion: .contentProcessed { _ in connection.cancel() })
        }
    }
}

@MainActor
final class AccountServiceTests: XCTestCase {
    private let credential = NativeCredential(token: "fixture", account: .init(id: "72", provider: "example"))

    private func service(_ handler: @escaping @Sendable (String) -> (Int, String)) async throws -> AccountService {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        let listener = try NWListener(using: parameters)
        addTeardownBlock { listener.cancel() }
        let queue = DispatchQueue(label: "AccountServiceTests")
        listener.newConnectionHandler = { connection in
            connection.start(queue: queue)
            AccountFixture.respond(connection, handler: handler)
        }
        listener.start(queue: queue)
        for _ in 0..<500 {
            if let port = listener.port, port != .any { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        let port = try XCTUnwrap(listener.port.flatMap { $0 == .any ? nil : $0 })
        return AccountService(origin: URL(string: "http://localhost:\(port.rawValue)/prefix")!)
    }

    func testSnapshotSaveAndSignOutPreserveScopeAndRevision() async throws {
        let workspace = Workspace(tasks: [TaskRecord(id: "task", title: "Bread")])
        let json = String(decoding: try JSONEncoder().encode(workspace), as: UTF8.self)
        let server = try await service { request in
            let headers = request.lowercased()
            guard headers.contains("authorization: bearer fixture\r\n"),
                  headers.contains("x-youdo-account: 72\r\n") else { return (401, "") }
            if request.hasPrefix("GET /prefix/api/workspace ") {
                return (200, #"{"revision":7,"workspace":\#(json)}"#)
            }
            if request.hasPrefix("PUT /prefix/api/workspace "),
               headers.contains("content-type: application/json\r\n"),
               request.contains(#""baseRevision":7"#), request.contains("Bread") {
                return (200, #"{"revision":8,"workspace":\#(json)}"#)
            }
            if request.hasPrefix("DELETE /prefix/api/v1/native-session ") { return (204, "") }
            return (404, "")
        }
        let loaded = try await server.snapshot(credential)
        XCTAssertEqual(loaded.revision, 7)
        XCTAssertEqual(loaded.workspace, workspace)
        let saved = try await server.save(workspace, at: loaded.revision, credential: credential)
        XCTAssertEqual(saved.revision, 8)
        XCTAssertEqual(saved.workspace, workspace)
        try await server.signOut(credential)
    }

    func testBadRevisionsRejectedAndHTTPStatusPreserved() async throws {
        let json = String(decoding: try JSONEncoder().encode(Workspace()), as: UTF8.self)
        let server = try await service { request in
            if request.hasPrefix("GET ") { return (200, #"{"revision":-1,"workspace":\#(json)}"#) }
            if request.hasPrefix("PUT ") { return (200, #"{"revision":6,"workspace":\#(json)}"#) }
            return (403, "")
        }
        do {
            _ = try await server.snapshot(credential)
            XCTFail("Accepted negative revision")
        } catch AccountError.invalidResponse {}
        do {
            _ = try await server.save(Workspace(), at: 6, credential: credential)
            XCTFail("Accepted unchanged revision")
        } catch AccountError.invalidResponse {}
        do {
            try await server.signOut(credential)
            XCTFail("Ignored HTTP failure")
        } catch AccountError.status(403) {}
    }

    func testOversizedWorkspaceRejectedBeforeSending() async throws {
        let server = try await service { _ in (500, "") }
        let huge = Workspace(tasks: [TaskRecord(id: "task", title: String(repeating: "a", count: 1_500_000))])
        do {
            _ = try await server.save(huge, at: 1, credential: credential)
            XCTFail("Accepted oversized workspace")
        } catch AccountError.status(413) {}
    }

    func testDeletionStatusUsesClaimWithoutCredential() async throws {
        let id = Data(repeating: 23, count: 32).base64URL
        let claim = Data(repeating: 255, count: 32).base64URL
        let server = try await service { request in
            if request.hasPrefix("POST /prefix/api/v1/account-deletions ") {
                return (201, #"{"id":"\#(id)","claim":"\#(claim)"}"#)
            }
            if request.hasPrefix("GET /prefix/api/v1/account-deletions/\(id) "),
               request.lowercased().contains("x-youdo-deletion-claim: " + claim.lowercased() + "\r\n"),
               !request.lowercased().contains("authorization:") {
                return (200, #"{"completed":true,"appleRevoked":false}"#)
            }
            return (400, "")
        }
        let receipt = try await server.prepareDeletion(credential)
        XCTAssertEqual(receipt.id, id)
        XCTAssertEqual(receipt.claim, claim)
        let outcome = try await server.deletionStatus(receipt)
        XCTAssertTrue(outcome.completed)
        XCTAssertEqual(outcome.appleRevoked, false)
        let bad = try await service { _ in (200, #"{"id":"AA","claim":"AA"}"#) }
        do {
            _ = try await bad.prepareDeletion(credential)
            XCTFail("Accepted short receipt")
        } catch AccountError.invalidResponse {}
    }

    func testCanonicalBase64URL() throws {
        let data = Data([0xfb, 0xff])
        XCTAssertEqual(data.base64URL, "-_8")
        XCTAssertEqual(try Data(base64URL: "-_8"), data)
        for invalid in ["+/8", "-_8=", "-_9", "a", "!"] {
            XCTAssertThrowsError(try Data(base64URL: invalid))
        }
    }

    #if os(iOS)
    func testBrowserAuthenticationRequiresSecureOrigin() async throws {
        let server = AccountService(origin: URL(string: "http://example.invalid")!)
        do {
            _ = try await server.signIn(provider: "example")
            XCTFail("Accepted insecure sign-in")
        } catch AccountError.invalidResponse {}
        let relative = AccountService(origin: URL(string: "/relative")!)
        do {
            try await relative.confirmDeletion(DeletionReceipt(id: "a", claim: "b"))
            XCTFail("Accepted missing host")
        } catch AccountError.invalidResponse {}
    }

    func testKeychainCredentialReplacementAndIdempotentClear() throws {
        let origin = URL(string: "https://\(UUID().uuidString).invalid")!
        defer { try? CredentialStore.clear(origin: origin) }
        XCTAssertNil(try CredentialStore.load(origin: origin))
        try CredentialStore.save(credential, origin: origin)
        XCTAssertEqual(try CredentialStore.load(origin: origin)?.account.id, "72")
        try CredentialStore.save(NativeCredential(token: "new", account: credential.account), origin: origin)
        XCTAssertEqual(try CredentialStore.load(origin: origin)?.token, "new")
        XCTAssertNil(try CredentialStore.load(origin: origin.appending(path: "other")))
        try CredentialStore.clear(origin: origin)
        XCTAssertNil(try CredentialStore.load(origin: origin))
        try CredentialStore.clear(origin: origin)
    }
    #endif
}
