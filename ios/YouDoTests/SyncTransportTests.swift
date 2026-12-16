import Foundation
import XCTest
@testable import YouDo

private final class MutationProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let client, let url = request.url else { return }
        let response: URLResponse
        if url.lastPathComponent == "invalid" {
            response = URLResponse(url: url, mimeType: nil, expectedContentLength: 0, textEncodingName: nil)
        } else {
            response = HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!
        }
        let headers = ["Authorization", "Idempotency-Key", "X-YouDo-Generation", "X-YouDo-Account",
                       "If-Match", "If-None-Match", "Content-Type"]
        var captured = Dictionary(uniqueKeysWithValues: headers.map { ($0, request.value(forHTTPHeaderField: $0) ?? "") })
        captured["path"] = url.path
        captured["method"] = request.httpMethod
        client.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client.urlProtocol(self, didLoad: try! JSONEncoder().encode(captured))
        client.urlProtocolDidFinishLoading(self)
    }
}

final class SyncTransportTests: XCTestCase {
    @MainActor
    func testConditionalRequestsCarryAccountAndMutationHeaders() async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [MutationProtocol.self]
        let session = URLSession(configuration: config)
        defer { session.invalidateAndCancel() }
        let token = NativeCredential(token: "test-only", account: .init(id: "5", provider: "test"))
        let transport = SyncTransport(origin: URL(string: "https://fixture.invalid/developer")!,
                                      credential: token, injectedSession: session)
        let key = UUID()
        let generation = UUID()
        let response = try await transport.request(["tasks", "a"], method: "PATCH", body: Data("{}".utf8),
                                                   key: key, generation: generation, version: SyncVersion(13))
        let headers = try JSONDecoder().decode([String: String].self, from: response)
        XCTAssertEqual(headers["path"], "/developer/api/v2/tasks/a")
        XCTAssertEqual(headers["method"], "PATCH")
        XCTAssertEqual(headers["Authorization"], "Bearer test-only")
        XCTAssertEqual(headers["X-YouDo-Account"], "5")
        XCTAssertEqual(headers["Idempotency-Key"], key.uuidString.lowercased())
        XCTAssertEqual(headers["X-YouDo-Generation"], generation.uuidString.lowercased())
        XCTAssertEqual(headers["If-Match"], "\"13\"")
        XCTAssertEqual(headers["Content-Type"], "application/json")
        let created = try await transport.request(["tasks", "b"], method: "PUT", body: Data(), create: true)
        let creation = try JSONDecoder().decode([String: String].self, from: created)
        XCTAssertEqual(creation["If-None-Match"], "*")
        XCTAssertEqual(creation["If-Match"], "")
        for path in ["../other", "invalid"] {
            do {
                _ = try await transport.request([path])
                XCTFail("Invalid segment or non-HTTP response accepted")
            } catch AccountError.invalidResponse {}
        }
    }

    @MainActor
    func testInvalidShareIsRejectedBeforeCreatingDefaultSession() async {
        let token = NativeCredential(token: "fixture", account: .init(id: "5", provider: "test"))
        let transport = SyncTransport(origin: URL(string: "https://fixture.invalid")!,
                                      credential: token, share: "parent/child")
        do {
            _ = try await transport.request(["changes"])
            XCTFail("Path traversal accepted")
        } catch AccountError.invalidResponse {
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }

    @MainActor
    func testSessionIsIsolated() async {
        let session = SyncTransport.session()
        defer { session.invalidateAndCancel() }
        XCTAssertNil(session.configuration.urlCache)
        XCTAssertFalse(session.configuration.httpShouldSetCookies)
        XCTAssertNil(session.configuration.httpCookieStorage)
        let request = URLRequest(url: URL(string: "https://fixture.invalid")!)
        let response = HTTPURLResponse(url: request.url!, statusCode: 302, httpVersion: nil, headerFields: nil)!
        let redirect = await (session.delegate as? RejectRedirect)?.urlSession(
            session, task: session.dataTask(with: request), willPerformHTTPRedirection: response, newRequest: request)
        XCTAssertTrue(session.delegate is RejectRedirect)
        XCTAssertNil(redirect)
    }
}
