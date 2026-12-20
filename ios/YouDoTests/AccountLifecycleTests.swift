import Foundation
import XCTest
@testable import YouDo

private final class AccountProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, let client else { return }
        let mode = url.pathComponents[1]
        let response: (Int, String)
        switch url.lastPathComponent {
        case "native-session" where request.httpMethod == "DELETE":
            response = (204, "")
        case "native-session":
            let id = mode == "invalid" ? "0" : "72"
            response = (201, #"{"token":"fixture","account":{"id":"\#(id)","provider":"test"}}"#)
        case "capabilities":
            switch mode {
            case "expired": response = (401, "")
            case "legacy": response = (404, "")
            case "offline": response = (503, "")
            case "items", "locked", "broken", "bundle", "head": response = (200, #"{"itemSync":true}"#)
            default: response = (200, #"{"itemSync":false}"#)
            }
        case "snapshot", "changes":
            let page = #"{"mode":"\#(url.lastPathComponent)","scope":{"type":"personal"},"readId":"00000000-0000-0000-0000-000000000001","generation":"00000000-0000-0000-0000-000000000002","through":"1","cursor":"cursor","pageIndex":0,"nextPage":null,"changes":[],"metadata":[]}"#
            response = (mode == "locked" ? 401 : mode == "broken" ? 503 : 200, page)
        case "uploads" where mode == "head":
            response = (409, #"{"error":{"code":"structural_conflict"}}"#)
        case "uploads" where mode == "bundle":
            response = (201, #"{"uploadId":"00000000-0000-0000-0000-000000000003"}"#)
        case "0" where mode == "bundle":
            response = (200, "{}")
        case "commit" where mode == "bundle":
            let mutation = request.value(forHTTPHeaderField: "Idempotency-Key")!
            response = (200, #"{"mutationId":"\#(mutation)","committedThrough":"1","affected":[]}"#)
        case "workspace":
            let snapshot = #"{"revision":1,"workspace":{"tasks":[],"groups":[],"lists":[]}}"#
            response = (Int(mode.dropFirst()) ?? 200, snapshot)
        case "account-deletions":
            let id = Data(repeating: 1, count: 32).base64URL
            response = (201, #"{"id":"\#(id)","claim":"\#(id)"}"#)
        case Data(repeating: 1, count: 32).base64URL:
            switch mode {
            case "missing": response = (404, "")
            case "pending": response = (200, #"{"completed":false}"#)
            default: response = (200, #"{"completed":true,"appleRevoked":false}"#)
            }
        default: response = (404, "")
        }
        let http = HTTPURLResponse(url: url, statusCode: response.0, httpVersion: nil, headerFields: nil)!
        client.urlProtocol(self, didReceive: http, cacheStoragePolicy: .notAllowed)
        client.urlProtocol(self, didLoad: Data(response.1.utf8))
        client.urlProtocolDidFinishLoading(self)
    }
}

@MainActor
final class AccountLifecycleTests: XCTestCase {
    private func fixture(_ mode: String, _ test: (WorkspaceModel, URL) async throws -> Void) async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AccountProtocol.self]
        let session = URLSession(configuration: config)
        let origin = try XCTUnwrap(URL(string: "https://\(UUID().uuidString).invalid/\(mode)"))
        let defaults = UserDefaults.standard
        let key = "YouDoAccountOrigin"
        let previous = defaults.object(forKey: key)
        defaults.set(origin.absoluteString, forKey: key)
        defer {
            defaults.set(previous, forKey: key)
            session.invalidateAndCancel()
            try? CredentialStore.clear(origin: origin)
            try? KeychainEntry(service: "com.getyoudo.account-deletion", account: origin.absoluteString).clear()
        }
        let model = WorkspaceModel()
        model.configureAccount { url in
            AccountService(origin: url, session: session) { start, host, path in
                XCTAssertEqual(host, origin.host())
                let completion = try XCTUnwrap(URL(string: "https://\(host)\(path)"))
                if path.contains("/delete/") {
                    return mode == "refused" ? completion.appending(queryItems: [.init(name: "error", value: "auth_failed")]) : completion
                }
                let items = try XCTUnwrap(URLComponents(url: start, resolvingAgainstBaseURL: false)?.queryItems)
                let state = try XCTUnwrap(items.first { $0.name == "state" }?.value)
                XCTAssertFalse(state.isEmpty)
                XCTAssertTrue(items.contains { $0.name == "challenge" })
                let parameter = mode == "denied" ? "error" : "code"
                return completion.appending(queryItems: [
                    .init(name: "state", value: mode == "mismatch" ? "wrong" : state),
                    .init(name: parameter, value: "fixture")
                ])
            }
        }
        await model.signIn("test")
        let scope = model.reminderScope
        defer { if scope != "guest" { try? GuestStore.deleteAccount(scope) } }
        for _ in 0..<200 where model.loadingAccount {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertFalse(model.loadingAccount)
        try await test(model, origin)
    }

    func testRejectInvalidCallbacks() async throws {
        for mode in ["invalid", "denied", "mismatch"] {
            try await fixture(mode) { model, origin in
                XCTAssertFalse(model.signedIn)
                XCTAssertNotNil(model.accountIssue)
                XCTAssertNil(try CredentialStore.load(origin: origin))
            }
        }
    }

    func testSignInAndSignOut() async throws {
        try await fixture("ok") { model, origin in
            XCTAssertEqual(model.workspace, Workspace())
            XCTAssertEqual(try CredentialStore.load(origin: origin)?.account.id, "72")
            await model.signOut()
            XCTAssertFalse(model.signedIn)
            XCTAssertNil(try CredentialStore.load(origin: origin))
        }
    }

    func testSessionErrors() async throws {
        for (mode, message) in [("expired", "session ended"), ("e409", "workspace changed"),
                                ("locked", "session ended"), ("e401", "session ended"),
                                ("broken", "load your account"), ("offline", "check account sync"),
                                ("e413", "too large"), ("e500", "load your account")] {
            try await fixture(mode) { model, _ in
                XCTAssertTrue(model.accountIssue?.contains(message) == true)
                XCTAssertEqual(model.signedIn, !["expired", "locked", "e401"].contains(mode))
            }
        }
    }

    func testItemSyncAndLegacyFallback() async throws {
        for mode in ["items", "legacy"] {
            try await fixture(mode) { model, _ in
                XCTAssertEqual(model.usesItemSync, mode == "items")
                XCTAssertEqual(model.workspace, Workspace())
                XCTAssertNil(model.accountIssue)
                if model.usesItemSync {
                    model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
                    let task = TaskRecord(id: "draft", title: "Pending")
                    XCTAssertTrue(model.change(intent: .edit(.task, task.id)) { $0.tasks.append(task) })
                    XCTAssertTrue(model.hasPendingEdits)
                    await model.signOut(discardPending: true)
                    XCTAssertFalse(model.hasPendingEdits)
                    XCTAssertFalse(model.signedIn)
                }
            }
        }
    }

    func testAccountDeletion() async throws {
        for mode in ["ok", "pending", "missing", "refused"] {
            try await fixture(mode) { model, origin in
                await model.deleteAccount()
                XCTAssertFalse(model.accountBusy)
                switch mode {
                case "pending":
                    await model.checkDeletion(reauthenticate: true)
                    XCTAssertTrue(model.hasDeletionRequest)
                    XCTAssertTrue(model.deletionMessage?.contains("awaiting") == true)
                case "missing":
                    await model.checkDeletion()
                    XCTAssertFalse(model.hasDeletionRequest)
                    XCTAssertTrue(model.signedIn)
                case "refused":
                    XCTAssertTrue(model.deletionMessage?.contains("identity") == true)
                    XCTAssertTrue(model.signedIn)
                default:
                    XCTAssertFalse(model.hasDeletionRequest)
                    XCTAssertFalse(model.signedIn)
                    XCTAssertNil(try CredentialStore.load(origin: origin))
                    XCTAssertTrue(model.deletionMessage?.contains("Apple") == true)
                }
            }
        }
    }
}

@MainActor
private final class TestWindow: UploadWindow {
    var expirationHandler: (() -> Void)?
    private(set) var results: [Bool] = []

    func setTaskCompleted(success: Bool) {
        results.append(success)
    }

    func waitForCompletion() async throws {
        for _ in 0..<200 where results.isEmpty {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(results.count, 1)
    }
}

extension AccountLifecycleTests {
    private func failedList(_ model: WorkspaceModel) async throws -> String {
        let list = try XCTUnwrap(model.createList("Shopping"))
        XCTAssertTrue(model.addTask("Bread", to: list, due: Date()))
        let window = TestWindow()
        model.runUpload(window)
        try await window.waitForCompletion()
        XCTAssertEqual(model.itemConflict?.operation, SyncActions.listBundle)
        return list
    }

    func testKeepOtherListRemoval() async throws {
        try await fixture("head") { model, _ in
            _ = try await failedList(model)
            model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
            let bread = try XCTUnwrap(model.workspace?.tasks.first)
            let other = try XCTUnwrap(model.createList("Other"))
            XCTAssertTrue(model.addTask("Tea", to: other, due: Date()))
            XCTAssertTrue(model.change(intent: .edit(.task, bread.id)) { $0.tasks[0].listId = other })
            XCTAssertTrue(model.removeList(other, moveTo: nil))

            model.resolveItemConflict(keep: false)
            XCTAssertEqual(model.workspace, Workspace())
            let store = AccountSyncStore(backing: try GuestStore.open(account: model.reminderScope))
            let removal = try XCTUnwrap(store.load().actions.last)
            XCTAssertEqual(removal.operation, "removeList")
            XCTAssertFalse(removal.changes.contains { $0.id == bread.id })
        }
    }

    func testDiscardRecurringEdits() async throws {
        try await fixture("head") { model, _ in
            _ = try await failedList(model)
            model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
            let bread = try XCTUnwrap(model.workspace?.tasks.first)
            XCTAssertTrue(model.change(intent: .edit(.task, bread.id)) {
                $0.tasks[0].due = "2026-12-16"
                $0.tasks[0].recurrence = .daily
            })
            model.complete(bread.id)
            let next = try XCTUnwrap(model.workspace?.tasks.first { $0.id != bread.id })
            model.togglePriority(next.id)

            model.resolveItemConflict(keep: false)
            XCTAssertEqual(model.workspace, Workspace())
            XCTAssertFalse(model.hasPendingEdits)
        }
    }

    func testBlockedListUpload() async throws {
        try await fixture("head") { model, _ in
            let list = try await failedList(model)
            XCTAssertTrue(model.addTask("Milk", to: list, due: Date()))
            let window = TestWindow()
            model.runUpload(window)
            try await window.waitForCompletion()
            XCTAssertEqual(window.results, [true])
            XCTAssertTrue(model.hasPendingEdits)

            model.resolveItemConflict(keep: true)
            let retry = TestWindow()
            model.runUpload(retry)
            try await retry.waitForCompletion()
            XCTAssertEqual(model.itemConflict?.headRetries, 2)
            XCTAssertEqual(retry.results, [true])
        }
    }

    func testRetryListBundle() async throws {
        try await fixture("head") { model, _ in
            let list = try XCTUnwrap(model.createList("Shopping"))
            XCTAssertTrue(model.addTask("Bread", to: list, due: Date()))
            let edits = model.workspace
            let window = TestWindow()
            model.runUpload(window)
            try await window.waitForCompletion()
            let blocked = try XCTUnwrap(model.itemConflict)
            XCTAssertEqual(blocked.headRetries, 2)

            let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                        navigation: WorkspaceNavigation(selection: "today"), started: .constant(true))
            _ = view.conflictReview
            let review = String(describing: view.reviewConflict(blocked))
            XCTAssertTrue(review.contains("Shopping"))
            XCTAssertTrue(review.contains("1 task"))
            XCTAssertTrue(review.contains("Discard list and tasks"))
            var unnamed = blocked
            unnamed.changes.removeFirst()
            XCTAssertTrue(String(describing: view.reviewConflict(unnamed)).contains("Untitled list"))
            view.keepEdit()
            XCTAssertNil(model.itemConflict)
            XCTAssertTrue(model.hasPendingEdits)
            XCTAssertEqual(model.workspace, edits)

            let retry = TestWindow()
            model.runUpload(retry)
            try await retry.waitForCompletion()
            XCTAssertNotEqual(model.itemConflict?.id, blocked.id)
            XCTAssertEqual(model.itemConflict?.headRetries, 2)
            XCTAssertEqual(model.workspace, edits)

            model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
            XCTAssertTrue(model.addTask("Milk", to: list, due: Date()))
            let milk = try XCTUnwrap(model.workspace?.tasks.last)
            model.togglePriority(milk.id)
            model.renameList(list, to: "Groceries")
            model.createGroup("Errands")
            let group = try XCTUnwrap(model.workspace?.groups.last)
            model.group(list, in: group.id)
            model.ungroup(group.id)

            let other = try XCTUnwrap(model.createList("Other"))
            XCTAssertTrue(model.addTask("Tea", to: other, due: Date()))
            XCTAssertTrue(model.removeList(other, moveTo: list))
            view.takeCurrent()
            let store = AccountSyncStore(backing: try GuestStore.open(account: model.reminderScope))
            let replica = try store.load()
            XCTAssertEqual(replica.actions.last?.fields["destinationId"], .string("inbox"))
            let saved = try replica.workspace()
            XCTAssertTrue(saved.tasks.contains { $0.title == "Tea" && $0.listId == "inbox" })
            XCTAssertEqual(saved, model.workspace)
            XCTAssertFalse(saved.groups.contains { $0.id == group.id })
            XCTAssertFalse(saved.lists.contains { $0.id == list })
            XCTAssertEqual(saved.tasks.filter { $0.title == "Milk" }.first?.listId, "inbox")
            XCTAssertTrue(saved.tasks.contains { $0.id == milk.id && $0.priority })
            XCTAssertFalse(saved.tasks.contains { $0.title == "Bread" })
        }
    }

    func testBlockedUpload() async throws {
        try await fixture("legacy") { model, _ in
            model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
            _ = try XCTUnwrap(model.createList("Shopping"))
            let window = TestWindow()
            model.runUpload(window)
            try await window.waitForCompletion()
            XCTAssertEqual(window.results, [true])
            XCTAssertNotNil(model.conflict)
            XCTAssertNil(window.expirationHandler)

            model.resolveConflict(useRemote: true)
            let resumed = TestWindow()
            model.runUpload(resumed)
            try await resumed.waitForCompletion()
            XCTAssertEqual(resumed.results, [true])
            XCTAssertNil(model.conflict)
            XCTAssertEqual(model.workspace, Workspace())
        }
    }

    func testBackgroundUploadLifecycle() async throws {
        let model = WorkspaceModel()
        let locked = TestWindow()
        model.startUpload(locked, access: .locked)
        XCTAssertEqual(locked.results, [false])
        XCTAssertNil(model.workspace)
        let guest = TestWindow()
        model.startUpload(guest, access: .available)
        XCTAssertEqual(guest.results, [true])

        try await fixture("items") { model, _ in
            let expired = TestWindow()
            model.runUpload(expired)
            expired.expirationHandler?()
            try await expired.waitForCompletion()
            XCTAssertEqual(expired.results, [false])

            let resumed = TestWindow()
            model.runUpload(resumed)
            try await resumed.waitForCompletion()
            XCTAssertEqual(resumed.results, [true])
        }
    }

    func testBackgroundReopensAccount() async throws {
        try await fixture("bundle") { model, _ in
            // Block new syncs and wait for any sign-in sync still using the store.
            model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
            let foreground = TestWindow()
            model.runUpload(foreground)
            try await foreground.waitForCompletion()

            let list = try XCTUnwrap(model.createList("Shopping"))
            XCTAssertTrue(model.addTask("Bread", to: list, due: Date()))
            XCTAssertTrue(model.addTask("Milk", to: list, due: Date()))

            let cold = WorkspaceModel()
            cold.configureAccount { _ in model.accountService! }
            let window = TestWindow()
            cold.runUpload(window)
            XCTAssertEqual(cold.workspace, model.workspace)
            XCTAssertTrue(cold.hasPendingEdits)
            try await window.waitForCompletion()
            XCTAssertEqual(window.results, [true])
            XCTAssertFalse(cold.hasPendingEdits)
        }
    }
}
