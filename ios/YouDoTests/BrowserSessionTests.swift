import AuthenticationServices
import XCTest
@testable import YouDo

private final class BrowserSession: ASWebAuthenticationSession {
    var launch: (() -> Bool)?
    override func start() -> Bool { launch?() ?? false }
}

@MainActor
final class BrowserSessionTests: XCTestCase {
    private let receipt = DeletionReceipt(id: "sample", claim: "secret")

    func testDeletionSession() async throws {
        let origin = try XCTUnwrap(URL(string: "https://example.invalid"))
        let service = AccountService(origin: origin, makeSession: { url, callback, complete in
            XCTAssertEqual(url, origin.appending(path: "auth/delete/sample"))
            let session = BrowserSession(url: url, callback: callback, completionHandler: complete)
            session.launch = { [weak session] in
                XCTAssertEqual(session?.prefersEphemeralWebBrowserSession, true)
                XCTAssertNotNil(session?.presentationContextProvider)
                complete(origin.appending(path: "auth/delete/complete"), nil)
                return true
            }
            return session
        })

        try await service.confirmDeletion(receipt)
        let session = AccountService.systemSession(origin, .https(host: "example.invalid", path: "/")) { _, _ in }
        XCTAssertNotNil(service.presentationAnchor(for: session))
        XCTAssertFalse(AccountService.anchor(in: []).isKeyWindow)
    }

    func testSessionFailures() async throws {
        let origin = try XCTUnwrap(URL(string: "https://example.invalid"))
        enum Failure { case launch, missingCallback, cancelled }
        for failure in [Failure.launch, .missingCallback, .cancelled] {
            let service = AccountService(origin: origin, makeSession: { url, callback, complete in
                let session = BrowserSession(url: url, callback: callback, completionHandler: complete)
                session.launch = {
                    guard failure != .launch else { return false }
                    complete(nil, failure == .cancelled ? CancellationError() : nil)
                    return true
                }
                return session
            })
            do {
                try await service.confirmDeletion(receipt)
                XCTFail("Unexpected browser success")
            } catch is CancellationError {
                XCTAssertEqual(failure, .cancelled)
            } catch AccountError.invalidResponse {
                XCTAssertNotEqual(failure, .cancelled)
            }
        }
    }
}
