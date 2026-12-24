import Foundation
import SwiftUI
import XCTest
@testable import YouDo

private final class RecoveryProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, let client else { return }
        // Exercise the foreground timer without live signals.
        if url.lastPathComponent == "wait" {
            client.urlProtocol(self, didFailWithError: URLError(.notConnectedToInternet))
            return
        }

        let page = #"{"mode":"\#(url.lastPathComponent)","scope":{"type":"personal"},"readId":"\#(UUID())","generation":"00000000-0000-0000-0000-000000000002","through":"1","cursor":"cursor","pageIndex":0,"nextPage":null,"changes":[],"metadata":[]}"#
        let data = Data(page.utf8)
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client.urlProtocol(self, didLoad: data)
        client.urlProtocolDidFinishLoading(self)
    }
}

@MainActor
final class WorkspaceRecoveryTests: XCTestCase {
    private func withAccount(model: WorkspaceModel = WorkspaceModel(), _ test: (WorkspaceModel, WorkspaceDatabase) async throws -> Void) async throws {
        let origin = try XCTUnwrap(URL(string: "https://\(UUID().uuidString).invalid"))
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [RecoveryProtocol.self]
        let session = URLSession(configuration: config)
        let defaults = UserDefaults.standard
        let key = "YouDoAccountOrigin"
        let previous = defaults.object(forKey: key)
        defaults.set(origin.absoluteString, forKey: key)
        defer {
            session.invalidateAndCancel()
            defaults.set(previous, forKey: key)
            try? CredentialStore.clear(origin: origin)
        }

        let account = NativeCredential.Account(id: "27", provider: "test")
        try CredentialStore.save(NativeCredential(token: "fixture", account: account), origin: origin)
        model.configureAccount { AccountService(origin: $0, session: session) }
        let scope = model.reminderScope
        guard scope != "guest" else { return XCTFail("Expected isolated account storage") }
        defer { try? WorkspaceDatabase.deleteAccount(scope) }
        try await test(model, WorkspaceDatabase.open(account: scope))
    }

    func testUnreadableStore() async throws {
        try await withAccount { model, store in
            try Data("invalid database".utf8).write(to: store.file)
            model.open()
            XCTAssertNotNil(model.error)
            XCTAssertNil(model.workspace)
        }
    }

    private func waitUntil(_ ready: () throws -> Bool) async throws {
        for _ in 0..<200 {
            if try ready() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("Workspace sync timed out")
    }

    func testForegroundPolling() async throws {
        try await withAccount { model, _ in
            let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
            let window = UIWindow(windowScene: scene)
            let content = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                           navigation: WorkspaceNavigation(selection: "today"), started: .constant(true))
            let host = UIHostingController(rootView: content.environment(\.scenePhase, .inactive))
            window.rootViewController = host
            window.isHidden = false
            defer { window.isHidden = true }
            try await waitUntil { model.workspace != nil }

            // Launch inactive, then leave the list open past the first refresh.
            let launch = model.now
            host.rootView = content.environment(\.scenePhase, .active)
            try await waitUntil { model.now > launch }
            let activation = model.now
            try await Task.sleep(for: .seconds(17))
            XCTAssertGreaterThan(model.now, activation)
        }
    }
}

extension WorkspaceRecoveryTests {
    private func renderAccount(_ model: WorkspaceModel, started: Bool) {
        let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                    navigation: WorkspaceNavigation(selection: "today"), started: .constant(started))
        _ = view.settings().body.signOutActions(.pending)
        _ = view.settings().body.signOutActions(.synced)
        let host = UIHostingController(rootView: view)
        let size = CGSize(width: 390, height: 844)
        host.view.frame = CGRect(origin: .zero, size: size)
        host.view.layoutIfNeeded()
        XCTAssertGreaterThan(host.sizeThatFits(in: size).height, 0)
    }

    func testAccountLaunchScreens() async throws {
        try await withAccount { model, _ in
            XCTAssertTrue(model.signedIn)
            model.accountIssue = "Retry later"
            renderAccount(model, started: true)
            XCTAssertTrue(model.signedIn)
            XCTAssertNil(model.workspace)
            model.accountIssue = nil
            model.open()
            XCTAssertTrue(model.loadingAccount)
            renderAccount(model, started: true)
            try await waitUntil { model.workspace != nil }
            renderAccount(model, started: true)
            XCTAssertEqual(model.workspace, Workspace())
            let service = try XCTUnwrap(model.accountService)
            try CredentialStore.clear(origin: service.origin)
            let guest = WorkspaceModel()
            guest.configureAccount { _ in service }
            guest.accountIssue = "Try signing in again"
            XCTAssertNil(guest.options)
            _ = SignInOptions(model: guest).body
            renderAccount(guest, started: false)
            XCTAssertFalse(guest.signedIn)
        }
    }
}

extension WorkspaceRecoveryTests {
    func testCancelledSnapshot() async throws {
        var delivered = false
        let model = WorkspaceModel(checkSyncCancellation: {
            delivered = true
            throw CancellationError()
        })
        try await withAccount(model: model) { model, _ in
            model.open()
            try await waitUntil { delivered && !model.loadingAccount }
            XCTAssertNil(model.workspace)
            XCTAssertNil(model.accountIssue)
            XCTAssertTrue(model.signedIn)
        }
    }
}
