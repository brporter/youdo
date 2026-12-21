import Foundation
import SwiftUI
import XCTest
@testable import YouDo

private final class RecoveryProtocol: URLProtocol, @unchecked Sendable {
    struct Snapshot: Encodable {
        let revision: Int64
        let workspace: Workspace
    }

    static func workspace(_ title: String) -> Workspace {
        Workspace(tasks: [TaskRecord(id: "task", title: title)])
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, let client else { return }
        do {
            let data: Data
            if url.lastPathComponent == "capabilities" {
                data = try JSONEncoder().encode(["itemSync": false])
            } else {
                guard url.lastPathComponent == "workspace" else { throw URLError(.badURL) }
                let saving = request.httpMethod == "PUT"
                let response = Snapshot(revision: saving ? 3 : 2,
                                        workspace: Self.workspace(saving ? "Later edit" : "Saved"))
                data = try JSONEncoder().encode(response)
            }

            let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
            client.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client.urlProtocol(self, didLoad: data)
            client.urlProtocolDidFinishLoading(self)
        } catch {
            client.urlProtocol(self, didFailWithError: error)
        }
    }
}

@MainActor
final class WorkspaceRecoveryTests: XCTestCase {
    private func withAccount(model: WorkspaceModel = WorkspaceModel(), _ test: (WorkspaceModel, GuestStore) async throws -> Void) async throws {
        let origin = try XCTUnwrap(URL(string: "https://\(UUID().uuidString).invalid/legacy"))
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
        defer { try? GuestStore.deleteAccount(scope) }
        try await test(model, GuestStore.open(account: scope))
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

    func testLostSaveResponse() async throws {
        try await withAccount { model, store in
            let later = RecoveryProtocol.workspace("Later edit")
            let cache = AccountCache(revision: 1, base: RecoveryProtocol.workspace("Original"),
                                     workspace: later, pendingWorkspace: RecoveryProtocol.workspace("Saved"))
            try store.saveValue(cache)
            model.open()

            // The pending edit reached the server. Only the later change still needs a save.
            try await waitUntil { try store.loadValue(AccountCache.self)?.revision == 3 }
            let saved = try XCTUnwrap(store.loadValue(AccountCache.self))
            XCTAssertEqual(saved.base, later)
            XCTAssertEqual(saved.workspace, later)
            XCTAssertNil(saved.pendingWorkspace)
            XCTAssertEqual(model.workspace, later)
            XCTAssertNil(model.conflict)
            XCTAssertNil(model.accountIssue)
        }
    }

    func testResolveDivergedRevision() async throws {
        try await withAccount { model, store in
            let local = RecoveryProtocol.workspace("Local")
            let remote = RecoveryProtocol.workspace("Saved")
            try store.saveValue(AccountCache(revision: 2, base: Workspace(), workspace: local))
            model.open()
            try await waitUntil { model.conflict != nil }
            XCTAssertEqual(model.conflict?.base, remote)
            XCTAssertEqual(model.workspace, local)

            model.accountIssue = "Retrying"
            let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                        navigation: WorkspaceNavigation(selection: "today"), started: .constant(true))
            view.useRemote()
            XCTAssertNil(model.conflict)
            try await waitUntil { model.accountIssue == nil }
            XCTAssertEqual(model.workspace, remote)
            XCTAssertEqual(try store.loadValue(AccountCache.self)?.workspace, remote)
        }
    }

    func testInvalidSavedWorkspace() async throws {
        try await withAccount { model, store in
            let invalid = RecoveryProtocol.workspace("")
            try store.saveValue(AccountCache(revision: 1, base: Workspace(), workspace: invalid))
            model.open()
            XCTAssertNotNil(model.error)
            XCTAssertNil(model.workspace)
            XCTAssertFalse(model.loadingAccount)
            XCTAssertEqual(try store.loadValue(AccountCache.self)?.workspace, invalid)
        }
    }
}

extension WorkspaceRecoveryTests {
    private func renderAccount(_ model: WorkspaceModel, started: Bool) {
        let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                    navigation: WorkspaceNavigation(selection: "today"), started: .constant(started))
        _ = view.settings().body.signOutActions(pending: true)
        _ = view.settings().body.signOutActions(pending: false)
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
            XCTAssertEqual(model.workspace, RecoveryProtocol.workspace("Saved"))
            let service = try XCTUnwrap(model.accountService)
            try CredentialStore.clear(origin: service.origin)
            let guest = WorkspaceModel()
            guest.configureAccount { _ in service }
            guest.accountIssue = "Try signing in again"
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

extension WorkspaceRecoveryTests {
    func testKeepLaterLocalEdit() async throws {
        try await withAccount { model, store in
            let local = RecoveryProtocol.workspace("Later edit")
            try store.saveValue(AccountCache(revision: 2, base: Workspace(), workspace: local))
            model.open()
            try await waitUntil { model.conflict != nil }
            let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                        navigation: WorkspaceNavigation(selection: "today"), started: .constant(true))
            view.useLocal()
            XCTAssertNil(model.conflict)
            try await waitUntil { try store.loadValue(AccountCache.self)?.revision == 3 }
            XCTAssertEqual(model.workspace, local)
            XCTAssertEqual(try store.loadValue(AccountCache.self)?.base, local)
        }
    }
}
