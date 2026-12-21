@preconcurrency import GoogleSignIn
@preconcurrency import MSAL
import AuthenticationServices
import SwiftUI
import Foundation
import XCTest
import Synchronization
@testable import YouDo

private final class CancelLogin: GoogleLogin, MicrosoftLogin {
    var configuration: GIDConfiguration?
    func signIn(withPresenting: UIViewController, hint: String?, additionalScopes: [String]?, nonce: String?) async throws -> GIDSignInResult {
        XCTAssertEqual(nonce, "nonce")
        throw CancellationError()
    }

    func acquireToken(with parameters: MSALInteractiveTokenParameters) async throws -> MSALResult {
        XCTAssertEqual(parameters.extraQueryParameters?["nonce"], "nonce")
        throw CancellationError()
    }
}

private final class AppleCredential: ASAuthorizationAppleIDCredential, @unchecked Sendable {
    override var authorizationCode: Data? { Data("code".utf8) }
}

private final class AccountProtocol: URLProtocol, @unchecked Sendable {
    private struct Upload {
        var staged: String
        var committed = "[]"
    }
    private static let changedHosts = Mutex<Set<String>>([])
    private static let uploads = Mutex<[String: Upload]>([:])

    private func uploadedRows() throws -> String {
        var data = request.httpBody ?? Data()
        if let stream = request.httpBodyStream {
            stream.open()
            defer { stream.close() }
            var buffer = [UInt8](repeating: 0, count: 4096)
            while true {
                let count = stream.read(&buffer, maxLength: buffer.count)
                if count <= 0 { break }
                data.append(contentsOf: buffer.prefix(count))
            }
        }

        let workspace = try JSONDecoder().decode(Workspace.self, from: data)
        let rows = try SyncKind.allCases.flatMap { kind in
            try workspace.syncIDs(kind).enumerated().map { index, id in
                try SyncRow(kind: kind, id: id, version: SyncVersion(2), deleted: false, position: String(index),
                            value: workspace.syncRecord(kind, id: id))
            }
        }
        return String(decoding: try JSONEncoder().encode(rows), as: UTF8.self)
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, let client else { return }
        let mode = url.pathComponents[1]
        let response: (Int, String)
        switch url.lastPathComponent {
        case "session" where mode == "empty":
            response = (200, #"{"providers":[]}"#)
        case "session":
            response = (200, #"{"providers":["apple","google","microsoft"],"ios":[{"provider":"apple","client":"com.getyoudo.ios","server":"web","issuer":"https://appleid.apple.com"}]}"#)
        case "challenge": response = (200, #"{"nonce":"server-nonce"}"#)
        case "login": response = (200, #"{"token":"new","account":{"id":"72","provider":"apple"}}"#)
        case "sign-ins" where request.httpMethod == "GET":
            response = (200, #"{"methods":["apple","google"],"suggested":true}"#)
        case "sign-ins":
            response = (200, #"{"version":"current","methods":["google","apple"],"target":"microsoft","remove":false,"workspaces":[{"tasks":3,"lists":1,"shares":2},{"tasks":1,"lists":1,"shares":0}]}"#)
        case "microsoft":
            let ticket = Data(repeating: 2, count: 32).base64URL
            response = (200, #"{"id":"\#(ticket)"}"#)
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
            let changes = Self.uploads.withLock { $0[url.host!]?.committed } ?? "[]"
            let page = #"{"mode":"\#(url.lastPathComponent)","scope":{"type":"personal"},"readId":"00000000-0000-0000-0000-000000000001","generation":"00000000-0000-0000-0000-000000000002","through":"2","cursor":"cursor","pageIndex":0,"nextPage":null,"changes":\#(changes),"metadata":[]}"#
            response = (mode == "locked" ? 401 : mode == "broken" ? 503 : 200, page)
        case "uploads" where mode == "head":
            response = (409, #"{"error":{"code":"structural_conflict"}}"#)
        case "uploads" where mode == "bundle":
            response = (201, #"{"uploadId":"00000000-0000-0000-0000-000000000003"}"#)
        case "0" where mode == "bundle":
            let rows = try! uploadedRows()
            Self.uploads.withLock { $0[url.host!] = Upload(staged: rows) }
            response = (200, "{}")
        case "commit" where mode == "bundle":
            Self.uploads.withLock { uploads in
                let rows = uploads[url.host!]!.staged
                uploads[url.host!]?.committed = rows
            }
            let mutation = request.value(forHTTPHeaderField: "Idempotency-Key")!
            response = (200, #"{"mutationId":"\#(mutation)","committedThrough":"2","affected":[]}"#)
        case "wait" where mode == "live":
            XCTAssertEqual(url.path, "/live/api/v2/wait")
            XCTAssertEqual(request.value(forHTTPHeaderField: "X-YouDo-Account"), "72")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer fixture")
            let first = Self.changedHosts.withLock { $0.insert(url.host!).inserted }
            response = (first ? 200 : 503, "")
        case "workspace" where mode == "live" && Self.changedHosts.withLock({ $0.contains(url.host!) }):
            let workspace = Workspace(tasks: [TaskRecord(title: "Added elsewhere")])
            let document = String(decoding: try! JSONEncoder().encode(workspace), as: UTF8.self)
            response = (200, #"{"revision":2,"workspace":\#(document)}"#)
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
                if path.contains("/link/") { return completion }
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

    private func render<V: View>(_ view: V) -> UIHostingController<V> {
        let host = UIHostingController(rootView: view)
        host.view.frame = CGRect(x: 0, y: 0, width: 390, height: 850)
        host.view.layoutIfNeeded()
        _ = host.sizeThatFits(in: host.view.bounds.size)
        return host
    }

    func testAccountControls() async throws {
        let guest = WorkspaceModel()
        guest.accountIssue = "Sign-in unavailable"
        _ = render(SignInButton(model: guest).chooser())
        XCTAssertFalse(guest.signedIn)

        try await fixture("empty") { model, _ in
            let form = DataSettings(model: model).body
            model.accountIssue = "Couldn’t sign out."
            _ = render(form)
            form.confirmSignOut()
            XCTAssertTrue(form.state.showSignOut)
            XCTAssertTrue(model.signedIn)
            form.signOut()
            for _ in 0..<200 where model.signedIn { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertFalse(model.signedIn)
            await model.loadProviders()
            XCTAssertEqual(model.options?.providers, [])
            _ = render(SignInButton(model: model).chooser())
        }
    }

    func testManageMethods() async throws {
        try await fixture("ok") { model, _ in
            let credential = try XCTUnwrap(model.credential)
            let settings = SignInSettings(model: model, credential: credential)
            _ = settings.body
            model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
            await model.updateMethods(.load)
            XCTAssertNotNil(model.methodMessage)
            model.conflict = nil
            model.manageSignIns()
            await Task.yield()
            for _ in 0..<100 where model.accountBusy || model.methods == nil { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(model.methods?.methods, ["apple","google"])
            _ = render(VStack { settings })
            await model.updateMethods(.verify("unknown"))
            XCTAssertNotNil(model.methodMessage)
            _ = render(VStack { settings })
            model.verifySignIn("microsoft")()
            for _ in 0..<100 where model.signInReview == nil { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(model.signInReview?.action, "Merge accounts")
            _ = render(VStack { settings })
            model.cancelSignIn()
            XCTAssertNil(model.signInReview)
            await model.updateMethods(.verify("microsoft"))
            model.confirmSignIn()
            for _ in 0..<100 where model.accountBusy || model.signInReview != nil { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(model.methodMessage, "Sign-in methods updated.")
            let remove = SignInReview(version: "a", target: "apple", remove: true, workspaces: [], methods: [])
            XCTAssertEqual(remove.action, "Remove sign-in")
            await model.signOut()
            let content = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                           navigation: WorkspaceNavigation(selection: "today"), started: .constant(false))
            _ = render(content)
            SignInOptions(model: model).reloadProviders()
            await model.signIn("apple") { request in
                XCTAssertEqual((request as? ASAuthorizationAppleIDRequest)?.nonce, "server-nonce")
                return .password(ASPasswordCredential(user: "wrong", password: "fixture"))
            }
            XCTAssertFalse(model.signedIn)
            let service = try XCTUnwrap(model.accountService)
            let signed = try await service.nativeLogin("google") { nonce in
                XCTAssertEqual(nonce, "server-nonce")
                return "proof"
            }
            XCTAssertEqual(signed.token, "new")

            let archive = NSKeyedArchiver(requiringSecureCoding: true)
            archive.encode("person", forKey: "user")
            archive.encode(Data("code".utf8), forKey: "authorizationCode")
            archive.encode([String](), forKey: "authorizedScopes")
            let reader = try NSKeyedUnarchiver(forReadingFrom: archive.encodedData)
            let result = try XCTUnwrap(AppleCredential(coder: reader))
            await model.signIn("apple") { _ in .appleID(result) }
            for _ in 0..<200 where model.loadingAccount { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertNotNil(model.workspace)
            XCTAssertTrue(model.signedIn)
            content.accountChanged()
            XCTAssertTrue(content.navigation.showDataSettings)
            await model.signOut()
        }
    }

    func testProviderRequests() async throws {
        AppClient.handle(URL(string: "msauth.com.getyoudo.ios://auth")!)
        AppClient.handle(URL(string: "example://callback")!)
        XCTAssertEqual(try AppClient.proof(Data("code".utf8)), "code")
        XCTAssertThrowsError(try AppClient.proof(nil))
        XCTAssertThrowsError(try AppClient.token(""))
        let unused: AppClient.AppleRequest = { _ in throw CancellationError() }
        var clients = SignInClients()
        let config = MSALPublicClientApplicationConfig(clientId: UUID().uuidString)
        _ = try clients.microsoft(config)
        clients.microsoft = { _ in CancelLogin() }
        clients.google = CancelLogin()
        for provider in ["google","microsoft"] {
            let client = AppClient(provider: provider, client: UUID().uuidString, server: "web",
                                   issuer: "https://login.microsoftonline.com/common/v2.0")
            XCTAssertEqual(client.installed, provider != "google")
            do {
                _ = try await client.authenticate("nonce", apple: unused, clients: clients)
                XCTFail("Expected cancellation")
            } catch is CancellationError {}
        }
        var tapped = false
        let button = render(AppleSignInButton { tapped = true })
        func tap(_ view: UIView) {
            if let button = view as? ASAuthorizationAppleIDButton { button.sendActions(for: .touchUpInside) }
            for child in view.subviews { tap(child) }
        }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = button
        window.isHidden = false
        defer { window.isHidden = true }
        window.layoutIfNeeded()
        tap(button.view)
        XCTAssertTrue(tapped)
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

    func testLongPollRefresh() async throws {
        try await fixture("live") { model, _ in
            XCTAssertEqual(model.workspace, Workspace())
            let observation = Task { await model.watchChanges() }
            for _ in 0..<100 where model.workspace?.tasks.isEmpty == true {
                try await Task.sleep(for: .milliseconds(20))
            }
            observation.cancel()
            await observation.value
            XCTAssertEqual(model.workspace?.tasks.first?.title, "Added elsewhere")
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
    private func pauseUploads(_ model: WorkspaceModel) async throws {
        // Join the sign-in worker before blocking further connectivity callbacks.
        let foreground = TestWindow()
        model.runUpload(foreground)
        model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
        try await foreground.waitForCompletion()
        XCTAssertEqual(foreground.results, [true])
    }

    private func queueShoppingList(_ model: WorkspaceModel) async throws -> String {
        try await pauseUploads(model)
        defer { model.conflict = nil }

        let list = try XCTUnwrap(model.createList("Shopping"))

        // A background launch can arrive between the two edits.
        let early = TestWindow()
        model.runUpload(early)
        try await early.waitForCompletion()
        XCTAssertNil(model.itemConflict)

        XCTAssertTrue(model.addTask("Bread", to: list, due: Date()))
        return list
    }

    private func failedList(_ model: WorkspaceModel) async throws -> String {
        let list = try await queueShoppingList(model)
        let window = TestWindow()
        model.runUpload(window)
        try await window.waitForCompletion()
        XCTAssertEqual(model.itemConflict?.operation, SyncActions.listBundle)
        return list
    }

    func testStandaloneDiscard() async throws {
        try await fixture("head") { model, _ in
            let list = try XCTUnwrap(model.createList("Shopping"))
            let window = TestWindow()
            model.runUpload(window)
            try await window.waitForCompletion()
            XCTAssertEqual(model.itemConflict?.operation, "create")
            model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
            XCTAssertTrue(model.addTask("Milk", to: list, due: Date()))
            model.resolveItemConflict(keep: false)
            XCTAssertNil(model.error)
            XCTAssertEqual(model.workspace?.tasks.first?.listId, "inbox")
        }
    }

    func testDiscardRemovedList() async throws {
        for move in [true, false] {
            try await fixture("head") { model, _ in
                let list = try await failedList(model)
                model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
                let target = try XCTUnwrap(model.createList("Other"))
                for name in ["Tea", "Milk"] {
                    XCTAssertTrue(model.addTask(name, to: list, due: Date()))
                }
                XCTAssertTrue(model.removeList(list, moveTo: move ? target : nil))
                if move { model.togglePriority(try XCTUnwrap(model.workspace?.tasks.last?.id)) }
                model.resolveItemConflict(keep: false)
                XCTAssertFalse(model.canUndo)
                XCTAssertEqual(model.workspace?.tasks.map(\.listId), move ? [target, target] : [])
                if move { XCTAssertEqual(model.workspace?.tasks.last?.priority, true) }
            }
        }
    }

    func testReversedSavePending() async throws {
        try await fixture("broken") { model, _ in
            let store = try GuestStore.open(account: model.reminderScope)
            let pending = Workspace(tasks: [TaskRecord(id: "draft", title: "Draft")])
            try store.saveValue(AccountCache(revision: 1, base: Workspace(), workspace: Workspace(), pendingWorkspace: pending))

            let cold = WorkspaceModel()
            cold.configureAccount { _ in model.accountService! }
            let window = TestWindow()
            cold.runUpload(window)
            try await window.waitForCompletion()
            XCTAssertTrue(cold.hasPendingEdits)
        }
    }

    func testLegacyUploadPending() async throws {
        try await fixture("broken") { model, _ in
            let store = try GuestStore.open(account: model.reminderScope)
            let dirty = Workspace(tasks: [TaskRecord(id: "draft", title: "Draft")])
            try store.saveValue(AccountCache(revision: 1, base: Workspace(), workspace: dirty, pendingWorkspace: dirty))
            let cold = WorkspaceModel()
            cold.configureAccount { _ in model.accountService! }
            let window = TestWindow()
            cold.runUpload(window)
            try await window.waitForCompletion()
            XCTAssertTrue(cold.hasPendingEdits)

            await cold.signOut(discardPending: true)
            XCTAssertFalse(cold.signedIn)
            let saved = try XCTUnwrap(store.loadValue(AccountCache.self))
            XCTAssertEqual(saved.workspace, saved.base)
            XCTAssertNil(saved.pendingWorkspace)
        }
    }

    func testEditDuringCancellation() async throws {
        try await fixture("head") { model, _ in
            let cold = WorkspaceModel()
            cold.configureAccount { _ in model.accountService! }
            let window = TestWindow()
            cold.runUpload(window)
            window.expirationHandler?()
            _ = try XCTUnwrap(cold.createList("Pending"))
            try await window.waitForCompletion()
            XCTAssertEqual(window.results, [false])
            for _ in 0..<200 where cold.itemConflict == nil {
                try await Task.sleep(for: .milliseconds(10))
            }
            XCTAssertNotNil(cold.itemConflict)
        }
    }

    func testForegroundRerun() async throws {
        try await fixture("head") { model, _ in
            model.scheduleSync()
            let window = TestWindow()
            model.runUpload(window)
            window.expirationHandler?()
            _ = try XCTUnwrap(model.createList("Pending"))
            try await window.waitForCompletion()
            XCTAssertEqual(window.results, [false])
            for _ in 0..<200 where model.itemConflict == nil {
                try await Task.sleep(for: .milliseconds(10))
            }
            XCTAssertNotNil(model.itemConflict)
        }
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
            let list = try await queueShoppingList(model)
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
            var collision = blocked
            collision.problem = "already_exists"
            XCTAssertTrue(String(describing: view.reviewConflict(collision)).contains("same ID"))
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
            _ = try XCTUnwrap(model.createList("Unrelated"))
            view.navigation.selected = list
            view.takeCurrent()
            XCTAssertEqual(view.navigation.selected, "inbox")
            let store = AccountSyncStore(backing: try GuestStore.open(account: model.reminderScope))
            let replica = try store.load()
            XCTAssertEqual(replica.actions.first { $0.operation == "removeList" }?.fields["destinationId"], .string("inbox"))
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
            try await pauseUploads(model)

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
            XCTAssertEqual(cold.workspace, model.workspace)
            let reopened = AccountSyncStore(backing: try GuestStore.open(account: model.reminderScope))
            XCTAssertEqual(try reopened.load().workspace(), model.workspace)
        }
    }
}
