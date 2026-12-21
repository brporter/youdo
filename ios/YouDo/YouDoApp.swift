import AuthenticationServices
import CryptoKit
import Network
import SwiftUI
import UserNotifications

@main
struct YouDoApp: App {
    @UIApplicationDelegateAdaptor(ReminderDelegate.self) private var notifications

    var body: some Scene {
        WindowGroup { WorkspaceView(notifications: notifications, model: notifications.model).onOpenURL(perform: AppClient.handle).tint(Color(red: 0.08, green: 0.37, blue: 0.35)) }
    }
}

@MainActor @Observable
final class ReminderDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    let model = WorkspaceModel()
    var destination: String?
    var destinationScope: String?

    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        BackgroundUpload.register(model)
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func takeDestination(scope: String, workspace: Workspace?) -> TaskRecord? {
        guard destinationScope == scope, let destination, let workspace else { return nil }
        self.destination = nil
        return workspace.tasks.first { $0.id == destination && $0.completedAt == nil }
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let request = response.notification.request
        let identifier = request.identifier
        let scope = request.content.userInfo["scope"] as? String
        await MainActor.run {
            destinationScope = scope
            destination = identifier
        }
    }
}

@MainActor @Observable
final class WorkspaceModel {
    private let checkSyncCancellation: () throws -> Void

    init(checkSyncCancellation: @escaping () throws -> Void = Task.checkCancellation) {
        self.checkSyncCancellation = checkSyncCancellation
    }

    var workspace: Workspace?
    var error: String?
    var undo: Workspace?
    private var syncUndo: SyncAction?
    private var itemStore: AccountSyncStore?
    private var itemCoordinator: SyncCoordinator?
    private var replica: SyncReplica?
    private var checkedItemSync = false
    private var rerunSync = false
    private enum SyncSource { case foreground, background, connectivity }
    private var foregroundSync = false
    private var localEditSerial = 0
    private var monitor: NWPathMonitor?
    var itemConflict: SyncAction? { replica?.actions.first { $0.problem != nil } }
    var canRetryBundle: Bool { itemConflict.map(SyncCoordinator.canRetryBundle) == true }
    private var pendingMigration: Bool {
        guard replica?.baseline == nil, let cache = accountCache else { return false }

        // A reversed edit may still have reached the server.
        return cache.workspace != cache.base || cache.pendingWorkspace != nil
    }
    var hasPendingEdits: Bool { replica?.actions.isEmpty == false || (usesItemSync && pendingMigration) }
    var usesItemSync: Bool { itemStore != nil }
    var canUndo: Bool { undo != nil || syncUndo != nil }
    var now = Date()
    private var store: GuestStore?
    private(set) var accountService: AccountService?
    private(set) var credential: NativeCredential?
    private var accountCache: AccountCache?
    private let uploadLease = UploadLease()
    private var syncTask: Task<Void, Never>?
    private var refreshTask: Task<Void, Never>?
    var accountIssue: String?
    var conflict: AccountCache? {
        didSet {
            if conflict != nil { BackgroundUpload.cancel() }
        }
    }
    var accountBusy = false
    var hasDeletionRequest = false
    var deletionMessage: String?

    var signedIn: Bool { credential != nil }
    var loadingAccount: Bool { signedIn && workspace == nil && syncTask != nil && accountIssue == nil }

    private static var defaultAccountOrigin: String? {
        #if DEBUG
        return nil
        #else
        return "https://getyoudo.com"
        #endif
    }

    private var testGuestAccount: String? {
        #if DEBUG
        if let value = UserDefaults.standard.string(forKey: "YouDoUITestStore"),
           let id = UUID(uuidString: value) { return "ui-test-" + id.uuidString }
        #endif
        return nil
    }

    func configureAccount(makeService: (URL) -> AccountService = { AccountService(origin: $0) }) {
        guard accountService == nil, testGuestAccount == nil,
              let configured = UserDefaults.standard.string(forKey: "YouDoAccountOrigin")
                ?? Self.defaultAccountOrigin,
              let origin = URL(string: configured), origin.scheme == "https", origin.host() != nil,
              origin.path.isEmpty || origin.path.range(of: #"\A/[a-z][a-z0-9-]{0,31}\z"#, options: .regularExpression) != nil,
              origin.user == nil, origin.password == nil, origin.query == nil, origin.fragment == nil
        else { return }
        accountService = makeService(origin)
        do {
            credential = try CredentialStore.load(origin: origin)
            hasDeletionRequest = try deletionEntry?.read() != nil
        }
        catch { accountIssue = "Your saved sign-in couldn’t be read. Try signing in again." }
    }

    private(set) var options: ProviderOptions?

    func loadProviders() async {
        options = try? await accountService?.options()
    }

    func signIn(_ provider: String, apple: AppClient.AppleRequest? = nil) async {
        guard let accountService, !accountBusy else { return }
        accountBusy = true
        accountIssue = nil
        defer { accountBusy = false }
        do {
            let candidate: NativeCredential
            if let apple, let client = options?.ios?.first(where: { $0.provider == provider && $0.installed }) {
                candidate = try await accountService.nativeLogin(provider) { nonce in
                    try await client.authenticate(nonce, apple: apple)
                }
            } else {
                candidate = try await accountService.signIn(provider: provider)
            }
            let available = options == nil ? nil : try? await accountService.methods(candidate)
            try CredentialStore.save(candidate, origin: accountService.origin)
            clearAccount()
            methods = available
            credential = candidate
            workspace = nil
            store = nil
            undo = nil
            conflict = nil
            open()
            refreshReminders()
        } catch {
            accountIssue = "Couldn’t sign in. Try again."
        }
    }

    private struct SavedDeletion: Codable {
        let account: String
        let receipt: DeletionReceipt
    }

    private var deletionEntry: KeychainEntry? {
        guard let service = accountService else { return nil }
        return KeychainEntry(service: "com.getyoudo.account-deletion", account: service.origin.absoluteString)
    }

    private func cacheAccount(_ account: String, origin: URL) -> String {
        let host = Data(SHA256.hash(data: Data(origin.absoluteString.utf8))).base64URL
        return host + "-" + account
    }

    private(set) var methods: SignInMethods?
    private(set) var signInReview: SignInReview?
    private(set) var methodMessage: String?

    func manageSignIns() { Task { await updateMethods(.load) } }
    func verifySignIn(_ name: String) -> () -> Void { { Task { await self.updateMethods(.verify(name)) } } }
    func confirmSignIn() { Task { await updateMethods(.confirm) } }
    func cancelSignIn() { signInReview = nil }

    enum MethodAction { case load, verify(String), confirm }

    func updateMethods(_ action: MethodAction) async {
        guard let credential, let accountService, !accountBusy else { return }
        accountBusy = true
        defer { accountBusy = false }
        methodMessage = nil
        do {
            if needsUpload || conflict != nil || hasPendingEdits {
                methodMessage = "Sync your edits before changing sign-ins."
                return
            }
            switch action {
            case .load:
                await loadProviders()
            case .verify(let provider):
                signInReview = try await accountService.prove(provider, credential: credential)
                return
            case .confirm:
                guard let review = signInReview, let id = review.id else { return }
                _ = try await accountService.review(id, credential: credential, version: review.version)
                signInReview = nil
                methodMessage = "Sign-in methods updated."
                scheduleSync()
            }
            methods = try await accountService.methods(credential)
        } catch {
            methodMessage = "Couldn’t verify this change. Check your sign-ins and try again."
        }
    }

    func deleteAccount() async {
        guard let credential, let accountService, let deletionEntry, !accountBusy, !hasDeletionRequest else { return }
        accountBusy = true
        deletionMessage = nil
        defer { accountBusy = false }
        do {
            let receipt = try await accountService.prepareDeletion(credential)
            let saved = SavedDeletion(account: credential.account.id, receipt: receipt)
            try deletionEntry.save(JSONEncoder().encode(saved))
            hasDeletionRequest = true
            await confirmDeletion(saved, with: accountService)
        } catch { deletionMessage = "Couldn’t start deletion. Try again." }
    }

    func checkDeletion(reauthenticate: Bool = false) async {
        guard let accountService, let deletionEntry, hasDeletionRequest, !accountBusy else { return }
        accountBusy = true
        defer { accountBusy = false }
        do {
            guard let data = try deletionEntry.read() else { return }
            let saved = try JSONDecoder().decode(SavedDeletion.self, from: data)
            if reauthenticate {
                await confirmDeletion(saved, with: accountService)
            } else {
                try await completeDeletion(saved, with: accountService, entry: deletionEntry)
            }
        } catch AccountError.status(404) {
            do {
                try deletionEntry.clear()
                hasDeletionRequest = false
                deletionMessage = "Couldn’t confirm deletion. If you’re still signed in, start a new request."
            } catch { deletionMessage = "Couldn’t clear the expired request. Try again." }
        } catch { deletionMessage = "Couldn’t check the deletion request. Try again when connected." }
    }

    private func confirmDeletion(_ saved: SavedDeletion, with service: AccountService) async {
        guard let deletionEntry else { return }
        do { try await service.confirmDeletion(saved.receipt) }
        catch AccountError.authenticationFailed {
            deletionMessage = "Couldn’t confirm your identity. Try again with the account you want to delete."
            return
        }
        catch { /* The callback can be interrupted after the server commits. Check the receipt. */ }
        do { try await completeDeletion(saved, with: service, entry: deletionEntry) }
        catch { deletionMessage = "Couldn’t check the deletion request. Try again when connected." }
    }

    private func completeDeletion(_ saved: SavedDeletion, with service: AccountService,
                                  entry: KeychainEntry) async throws {
        let result = try await service.deletionStatus(saved.receipt)
        guard result.completed else {
            deletionMessage = "Deletion is awaiting confirmation. Sign in with the account you want to delete."
            return
        }
        if try CredentialStore.load(origin: service.origin)?.account.id == saved.account {
            try CredentialStore.clear(origin: service.origin)
        }
        if credential?.account.id == saved.account {
            clearAccount()
            open()
            refreshReminders()
        }
        try GuestStore.deleteAccount(cacheAccount(saved.account, origin: service.origin))
        try entry.clear()
        hasDeletionRequest = false
        deletionMessage = result.appleRevoked == false
            ? "Account deleted. Remove YouDo under Sign in with Apple in Settings to disconnect Apple access."
            : "Account deleted."
    }

    func signOut(discardPending: Bool = false) async {
        guard let credential, let accountService, !accountBusy else { return }
        accountBusy = true
        defer { accountBusy = false }
        do {
            if discardPending, let itemStore {
                syncTask?.cancel()
                await syncTask?.value
                syncTask = nil
                uploadLease.end()

                // Clear both migration sources in case the sign-out request fails.
                if pendingMigration, let cache = accountCache {
                    try saveAccount(AccountCache(revision: cache.revision, base: cache.base, workspace: cache.base))
                    itemCoordinator = SyncCoordinator(transport: accountService.transport(for: credential),
                                                      store: itemStore, legacy: nil)
                }

                try itemStore.discardPending()
                let current = try itemStore.load()
                replica = current
                workspace = current.baseline == nil ? workspace : try current.workspace()
                syncUndo = nil
            }
            try await accountService.signOut(credential)
            try CredentialStore.clear(origin: accountService.origin)
            clearAccount()
            open()
            refreshReminders()
        } catch { accountIssue = "Couldn’t sign out. Try again when you’re connected." }
    }

    private func lockExpiredSession() {
        do { if let origin = accountService?.origin { try CredentialStore.clear(origin: origin) } }
        catch { accountIssue = "Couldn’t clear the expired sign-in." }
        clearAccount()
        open()
        refreshReminders()
        accountIssue = "Your session ended. Sign in again to sync your tasks."
    }

    private func clearAccount() {
        signInReview = nil
        methods = nil
        methodMessage = nil
        BackgroundUpload.cancel()
        uploadLease.end()
        syncTask?.cancel()
        syncTask = nil
        itemStore = nil
        itemCoordinator = nil
        replica = nil
        syncUndo = nil
        checkedItemSync = false
        rerunSync = false
        monitor?.cancel()
        monitor = nil
        credential = nil
        accountIssue = nil
        conflict = nil
        accountCache = nil
        workspace = nil
        store = nil
        undo = nil
    }

    private var needsUpload: Bool {
        pendingMigration || replica?.needsUpload == true
    }

    enum UploadAccess { case locked, available }

    func runUpload(_ window: any UploadWindow) {
        startUpload(window, access: UIApplication.shared.isProtectedDataAvailable ? .available : .locked)
    }

    // Schedule recovery before opening protected data or attempting the network.
    func startUpload(_ window: any UploadWindow, access: UploadAccess) {
        // A queued launch can arrive after a conflict paused uploads.
        guard conflict == nil else {
            window.setTaskCompleted(success: true)
            return
        }

        BackgroundUpload.request()
        guard access == .available else {
            window.setTaskCompleted(success: false)
            return
        }
        configureAccount()
        guard signedIn else {
            if accountIssue == nil { BackgroundUpload.cancel() }
            window.setTaskCompleted(success: accountIssue == nil)
            return
        }

        // Cold launches and live scenes use the same account and sync worker.
        if store == nil { open(.background) }
        else { scheduleSync(.background) }
        let work = syncTask
        window.expirationHandler = { [weak self, weak window] in
            guard let self, let window else { return }
            if let work, syncTask == work && !foregroundSync {
                work.cancel()
                return
            }
            window.expirationHandler = nil
            window.setTaskCompleted(success: false)
        }
        Task {
            await work?.value
            if work?.isCancelled == true && syncTask == work {
                syncTask = nil
                uploadLease.end()
                // An edit can arrive while the expired request is unwinding.
                if foregroundSync { scheduleSync() }
            }
            guard window.expirationHandler != nil else { return }
            window.expirationHandler = nil
            window.setTaskCompleted(success: work?.isCancelled == false && accountIssue == nil && !needsUpload)
        }
    }

    func watchChanges() async {
        guard let credential, let accountService else { return }
        await accountService.transport(for: credential).observeChanges {
            self.scheduleSync()
        }
    }

    func scheduleSync() { scheduleSync(.foreground) }

    private func scheduleSync(_ source: SyncSource) {
        guard signedIn, store != nil, conflict == nil else { return }
        if needsUpload {
            BackgroundUpload.request()
            uploadLease.begin()
        }

        if syncTask != nil {
            if source == .foreground { foregroundSync = true }
            rerunSync = true
            return
        }
        foregroundSync = source == .foreground
        syncTask = Task {
            repeat {
                rerunSync = false
                await syncAccount()
            } while rerunSync && conflict == nil && !Task.isCancelled

            if Task.isCancelled { return }
            syncTask = nil
            uploadLease.end()
            if !needsUpload && accountIssue == nil { BackgroundUpload.cancel() }
        }
    }

    private func openItemSync(_ local: AccountSyncStore, transport: SyncTransport) throws {
        try local.initialize()
        let current = try local.load()
        itemStore = local
        replica = current
        itemCoordinator = SyncCoordinator(transport: transport, store: local, legacy: accountCache)
        if current.baseline != nil { workspace = try current.workspace() }
        else if let legacy = accountCache?.workspace, !current.actions.isEmpty {
            let nodes = try SyncKind.allCases.flatMap { kind in
                try legacy.syncIDs(kind).enumerated().map { index, id in
                    try SyncRow(kind: kind, id: id, version: SyncVersion(0), deleted: false,
                                position: String(index * 1024), value: legacy.syncRecord(kind, id: id))
                }
            }
            var local = current
            local.nodes = nodes
            workspace = try local.workspace()
        }
        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { [weak self] path in
            guard path.status == .satisfied else { return }
            Task { @MainActor in self?.scheduleSync(.connectivity) }
        }
        monitor.start(queue: DispatchQueue(label: "com.getyoudo.sync-connectivity"))
        self.monitor = monitor
    }

    func syncItems(_ coordinator: SyncCoordinator) async {
        do {
            let original = localEditSerial
            let (current, confirmed) = try await coordinator.syncProjection()
            try checkSyncCancellation()
            guard original == localEditSerial else { rerunSync = true; return }
            replica = current
            if let confirmed { workspace = confirmed }
            accountIssue = nil
            refreshReminders()
        } catch is CancellationError {
            return
        } catch let failure as SyncHTTPError where failure.status == 401 {
            if !Task.isCancelled { lockExpiredSession() }
        } catch {
            if !Task.isCancelled {
                accountIssue = workspace == nil ? "Couldn’t load your account. Try again when connected."
                    : "Couldn’t sync. Your edits are saved on this device."
            }
        }
    }

    private func saveAccount(_ cache: AccountCache) throws {
        guard let store else { throw WorkspaceError.storage }
        try store.saveValue(cache)
        accountCache = cache
        workspace = cache.workspace
    }

    private func syncAccount() async {
        guard let credential, let accountService else { return }
        if let itemCoordinator { await syncItems(itemCoordinator); return }
        if !checkedItemSync, let store {
            struct Capabilities: Decodable { let itemSync: Bool }
            let transport = accountService.transport(for: credential)
            do {
                let data = try await transport.request(["capabilities"])
                try Task.checkCancellation()
                checkedItemSync = true
                if try JSONDecoder().decode(Capabilities.self, from: data).itemSync {
                    try openItemSync(AccountSyncStore(backing: store), transport: transport)
                    if let itemCoordinator { await syncItems(itemCoordinator) }
                    return
                }
            } catch let error as SyncHTTPError where error.status == 404 {
                checkedItemSync = true
            } catch let error as SyncHTTPError where error.status == 401 {
                if !Task.isCancelled { lockExpiredSession() }
                return
            } catch is CancellationError { return }
            catch {
                checkedItemSync = false
                accountIssue = "Couldn’t check account sync. Try again when connected."
                return
            }
        }
        do {
            let remote = try await accountService.snapshot(credential)
            try checkSyncCancellation()
            let confirmed = AccountCache(revision: remote.revision, base: remote.workspace, workspace: remote.workspace)
            var cache = accountCache ?? confirmed
            if remote.revision == cache.revision + 1, remote.workspace == cache.pendingWorkspace {
                // The previous save reached the server even though its response was lost.
                cache.revision = remote.revision
                cache.base = remote.workspace
            }
            let disagreement = remote.revision < cache.revision ||
                (remote.revision == cache.revision && remote.workspace != cache.base)
            let merged: Workspace
            do {
                if disagreement && cache.workspace != remote.workspace { throw WorkspaceError.changed }
                merged = try Workspace.merge(base: cache.base, local: cache.workspace, remote: remote.workspace)
            } catch {
                conflict = AccountCache(revision: remote.revision, base: remote.workspace, workspace: cache.workspace)
                return
            }
            cache = AccountCache(revision: remote.revision, base: remote.workspace, workspace: merged)
            if merged != remote.workspace {
                cache.pendingWorkspace = merged
                try saveAccount(cache)
                let saved = try await accountService.save(merged, at: remote.revision, credential: credential)
                try Task.checkCancellation()
                guard let latest = accountCache else { return }
                cache = AccountCache(revision: saved.revision, base: saved.workspace, workspace: latest.workspace)
            }
            try saveAccount(cache)
            accountIssue = nil
            refreshReminders()
        } catch is CancellationError {
            return
        } catch AccountError.status(401) {
            if !Task.isCancelled { lockExpiredSession() }
        } catch AccountError.status(409) {
            accountIssue = "The workspace changed. Your edits are saved here while YouDo checks again."
        } catch AccountError.status(413) {
            accountIssue = "This workspace is too large to sync. Your edits are saved on this device."
        } catch {
            accountIssue = workspace == nil
                ? "Couldn’t load your account workspace. Try again when connected."
                : "Couldn’t sync. Your edits are saved on this device."
        }
    }

    func addDeviceTasks(_ source: Workspace) -> Bool {
        change(intent: .transfer("mergeGuest", nil), undoable: itemStore == nil) { current in
            current = try current.addingGuestWorkspace(source)
        }
    }

    func importWorkspace(_ incoming: Workspace, raw: SyncValue? = nil) -> Bool {
        change(intent: .transfer("mergeBackup", raw), undoable: itemStore == nil) { current in
            current = try Workspace.merge(base: Workspace(), local: current, remote: incoming)
        }
    }

    func resolveConflict(useRemote: Bool) {
        guard var conflict else { return }
        if useRemote { conflict.workspace = conflict.base }
        else if let workspace { conflict.workspace = workspace }
        do {
            try saveAccount(conflict)
            self.conflict = nil
            scheduleSync()
        } catch { accountIssue = "Couldn’t save that choice. Try again." }
    }

    func resolveItemConflict(keep: Bool) {
        guard let itemStore, var action = itemConflict else { return }
        do {
            if keep && canRetryBundle {
                // Keep every edit and rebuild the upload against the latest revision.
                action.id = UUID()
                action.frozen = nil
                action.problem = nil
                action.headRetries = nil
                action.expirationRetries = nil
                action.retries = 0
                action.retryDate = nil
                try itemStore.update(action)
            } else if keep {
                guard action.operation == "patch", let old = action.changes.first, let remote = action.remote,
                      let desired = old.desired else { return }
                var fields = remote.fields
                var keys = Set(desired.fields.keys)
                if let original = old.original { keys.formUnion(original.fields.keys) }
                for key in keys where old.original?[key] != desired[key] {
                    fields[key] = desired[key]
                }
                action.changes = [SyncEdit(kind: old.kind, id: old.id, original: remote, desired: .object(fields))]
                action.id = UUID()
                action.frozen = nil
                action.problem = nil
                action.retries = 0
                try itemStore.update(action)
            } else if action.operation == SyncActions.listBundle ||
                        (action.operation == "create" && action.changes.first?.kind == .list) {
                try itemStore.discardBundle(action)
                // Discarding a list can remove or rewrite the undo action.
                syncUndo = nil
            } else { try itemStore.remove(action.sequence) }
            let current = try itemStore.load()
            localEditSerial += 1
            replica = current
            workspace = try current.workspace()
            scheduleSync()
        } catch { self.error = "Couldn’t save that choice. Try again." }
    }

    func undoEdit() {
        if let undo {
            change { $0 = undo }
            return
        }
        guard let action = syncUndo, let itemStore, let workspace else { return }
        do {
            let current = try itemStore.load()
            if let queued = current.actions.first(where: { $0.id == action.id }) {
                let ids = Set(action.changes.map(\.key))
                guard !current.actions.contains(where: { $0.sequence > queued.sequence && $0.changes.contains { ids.contains($0.key) } })
                else { throw WorkspaceError.changed }
                try itemStore.remove(queued.sequence, onlyUnsent: queued.id)
            } else if let edit = action.changes.first {
                for edit in action.changes {
                    guard let intended = edit.desired?.fields else { continue }
                    let actual = try workspace.syncRecord(edit.kind, id: edit.id)
                    let checked = action.operation == "patch" ? intended.filter { edit.original?[$0.key] != $0.value } : intended
                    guard checked.allSatisfy({ actual?[$0.key] == $0.value }) else { throw WorkspaceError.changed }
                }
                if action.operation == "completeRecurring" {
                    _ = change(intent: .completion(edit.id, dates.calendar.timeZone)) { try $0.reopen(edit.id) }
                    return
                }
                if action.operation == "patch", let original = edit.original, let desired = edit.desired,
                   let actual = try workspace.syncRecord(edit.kind, id: edit.id) {
                    var fields = actual.fields
                    for key in Set(original.fields.keys).union(desired.fields.keys) where original[key] != desired[key] {
                        guard actual[key] == desired[key] else { throw WorkspaceError.changed }
                        fields[key] = original.fields[key]
                    }
                    let data = try JSONEncoder().encode(fields)
                    _ = change(intent: .edit(edit.kind, edit.id)) { workspace in
                        switch edit.kind {
                        case .task:
                            if let index = workspace.tasks.firstIndex(where: { $0.id == edit.id }) {
                                workspace.tasks[index] = try JSONDecoder().decode(TaskRecord.self, from: data)
                            }
                        case .list:
                            if let index = workspace.lists.firstIndex(where: { $0.id == edit.id }) {
                                workspace.lists[index] = try JSONDecoder().decode(TaskList.self, from: data)
                            }
                        case .group:
                            if let index = workspace.groups.firstIndex(where: { $0.id == edit.id }) {
                                workspace.groups[index] = try JSONDecoder().decode(ListGroup.self, from: data)
                            }
                        }
                    }
                    return
                }
                var records: [SyncValue] = []
                var inverses: [SyncEdit] = []
                for item in action.changes {
                    guard let original = item.original else { throw WorkspaceError.changed }
                    let row = current.nodes.first { $0.key == item.key }
                    let tombstone = current.tombstones.first { $0.key == item.key }
                    var record: [String: SyncValue] = ["kind": .string(item.kind.rawValue), "value": original,
                                                       "afterId": item.afterId.map(SyncValue.string) ?? .null]
                    if let row { record["expectedVersion"] = .string(String(row.version.value)) }
                    else if let tombstone { record["deletedVersion"] = .string(String(tombstone.version.value)) }
                    else { throw WorkspaceError.changed }
                    records.append(.object(record))
                    inverses.append(SyncEdit(kind: item.kind, id: item.id, original: row?.value, desired: original, afterId: item.afterId))
                }
                _ = try itemStore.enqueue(SyncAction(generation: current.baseline?.generation, operation: "restoreSelection",
                    changes: inverses, fields: ["records": .array(records)]))
            }
            let updated = try itemStore.load()
            localEditSerial += 1
            replica = updated
            self.workspace = try updated.workspace()
            syncUndo = nil
            error = nil
            scheduleSync()
        } catch { self.error = "Couldn’t undo this edit. Check whether it has synced or changed, then try again." }
    }

    func exportWorkspace() throws -> Data {
        if let replica, replica.baseline != nil { return try JSONEncoder().encode(replica.document()) }
        guard let workspace else { throw WorkspaceError.storage }
        return try JSONEncoder().encode(workspace)
    }

    var dates: TaskDates { TaskDates() }
    var today: String { dates.day(now) }

    func open() { open(.foreground) }

    private func open(_ source: SyncSource) {
        do {
            if let credential, let accountService {
                let store = try GuestStore.open(account: cacheAccount(credential.account.id, origin: accountService.origin))
                if let cache = try store.loadValue(AccountCache.self) {
                    _ = try cache.base.validated()
                    workspace = try cache.workspace.validated()
                    accountCache = cache
                }
                self.store = store
                let itemStore = AccountSyncStore(backing: store)
                if try itemStore.isEnabled(), itemCoordinator == nil {
                    checkedItemSync = true
                    try openItemSync(itemStore, transport: accountService.transport(for: credential))
                }
                accountIssue = nil
                scheduleSync(source)
            } else {
                let store = try GuestStore.open(account: testGuestAccount ?? "guest")
                workspace = try store.load()
                self.store = store
            }
            error = nil
        } catch {
            self.error = "Your workspace couldn’t be opened. Try again."
        }
    }

    @discardableResult
    func change(intent: SyncIntent? = nil, undoable: Bool = false, _ update: (inout Workspace) throws -> Void) -> Bool {
        guard let before = workspace, let store else { return false }
        do {
            var after = before
            try update(&after)
            if let itemStore, var current = replica {
                guard let intent else { throw WorkspaceError.invalid }
                if let action = try SyncActions.prepare(intent, before: before, after: after, replica: current) {
                    let saved = try itemStore.enqueue(action)
                    localEditSerial += 1
                    current.actions.append(saved)
                    replica = current
                    workspace = after
                    syncUndo = undoable ? saved : nil
                    scheduleSync()
                }
            } else if var cache = accountCache {
                cache.workspace = after
                try saveAccount(cache)
                scheduleSync()
            } else {
                try store.save(after)
                workspace = after
            }
            error = nil
            undo = undoable && itemStore == nil ? before : nil
            refreshReminders()
            return true
        } catch WorkspaceError.changed {
            error = "This task changed. Open it again to see the latest version."
        } catch {
            self.error = "Changes couldn’t be saved. Try again."
        }
        return false
    }

    var reminderScope: String {
        if let credential, let origin = accountService?.origin {
            return cacheAccount(credential.account.id, origin: origin)
        }
        return "guest"
    }

    func createGroup(_ name: String) {
        let value = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard hasText(value) else { return }
        let group = ListGroup(name: value)
        change(intent: .edit(.group, group.id)) { $0.groups.append(group) }
    }

    func createList(_ name: String) -> String? {
        let value = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard hasText(value) else { return nil }
        let list = TaskList(name: value)
        return change(intent: .edit(.list, list.id), { $0.lists.append(list) }) ? list.id : nil
    }

    private func editList(_ id: String, update: (inout TaskList) -> Void) {
        change(intent: .edit(.list, id)) { data in
            guard let index = data.lists.firstIndex(where: { $0.id == id }) else { return }
            update(&data.lists[index])
        }
    }

    func renameList(_ id: String, to name: String) {
        let value = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard hasText(value) else { return }
        editList(id) { $0.name = value }
    }

    func sortList(_ id: String, by sort: ListSort) {
        editList(id) { $0.sort = sort }
    }

    func group(_ list: String, in group: String) {
        editList(list) { $0.groupId = group }
    }

    func ungroup(_ id: String) {
        change(intent: .removeGroup(id)) { $0.ungroup(id) }
    }

    func moveList(_ list: TaskList, direction: Int) {
        change(intent: .reorder(.list, list.id)) { $0.moveList(list, direction: direction) }
    }

    func removeList(_ id: String, moveTo target: String?) -> Bool {
        change(intent: .removeList(id, target), undoable: true) { $0.removeList(id, moveTo: target) }
    }

    func addTask(_ title: String, to view: String, due: Date) -> Bool {
        guard let task = workspace?.newTask(title, in: view, today: today, due: dates.day(due)) else {
            return false
        }
        return change(intent: .edit(.task, task.id)) { $0.tasks.append(task) }
    }

    private func editTask(_ id: String, update: (inout TaskRecord) -> Void) {
        change(intent: .edit(.task, id)) { data in
            guard let index = data.tasks.firstIndex(where: { $0.id == id }) else { return }
            update(&data.tasks[index])
        }
    }

    func dismissReminder(_ id: String) {
        editTask(id) {
            $0.reminderDelivered = true
            $0.reminderDismissed = true
        }
    }

    func togglePriority(_ id: String) {
        editTask(id) { $0.priority.toggle() }
    }

    func selectToday(_ id: String) {
        editTask(id) { $0.selectedDate = today }
    }

    func complete(_ id: String) {
        change(intent: .completion(id, dates.calendar.timeZone), undoable: true) {
            $0.complete(id, now: now, dates: dates)
        }
    }

    func reopen(_ id: String) {
        change(intent: .completion(id, dates.calendar.timeZone), undoable: true) {
            try $0.reopen(id)
        }
    }

    func refreshReminders(requestPermission: Bool = false) {
        refreshTask?.cancel()
        refreshTask = Task {
            await updateReminders(using: UNUserNotificationCenter.current(), requestPermission: requestPermission)
        }
    }

    func updateReminders(using center: any ReminderCenter, requestPermission: Bool) async {
        if requestPermission, await center.reminderAuthorization() == .notDetermined {
            _ = try? await center.requestAuthorization(options: [.alert, .sound])
        }
        let status = await center.reminderAuthorization()
        let pending = await center.pendingNotificationRequests()
        guard !Task.isCancelled else { return }
        guard status == .authorized || status == .provisional else {
            center.removePendingNotificationRequests(withIdentifiers: pending.map(\.identifier))
            return
        }
        let plan = ReminderPlan(workspace: workspace, scope: reminderScope, pending: pending, now: Date())
        center.removePendingNotificationRequests(withIdentifiers: plan.removed)
        for request in plan.added {
            guard !Task.isCancelled else { return }
            try? await center.add(request)
        }
    }
}

@MainActor
protocol ReminderCenter {
    func reminderAuthorization() async -> UNAuthorizationStatus
    func requestAuthorization(options: UNAuthorizationOptions) async throws -> Bool
    func pendingNotificationRequests() async -> [UNNotificationRequest]
    func removePendingNotificationRequests(withIdentifiers identifiers: [String])
    func add(_ request: UNNotificationRequest) async throws
}

extension UNUserNotificationCenter: ReminderCenter {
    func reminderAuthorization() async -> UNAuthorizationStatus {
        await notificationSettings().authorizationStatus
    }
}

struct ReminderPlan {
    let removed: [String]
    let added: [UNNotificationRequest]

    init(workspace: Workspace?, scope: String, pending: [UNNotificationRequest], now: Date) {
        let future = workspace?.upcomingReminders(at: now) ?? []
        let wanted = Dictionary(uniqueKeysWithValues: future.map { ($0.id, $0.reminderTime) })
        let unchanged = Set(pending.compactMap { request -> String? in
            guard request.content.userInfo["scope"] as? String == scope,
                  let time = request.content.userInfo["reminder"] as? Int64,
                  time == wanted[request.identifier] else { return nil }
            return request.identifier
        })
        removed = pending.map(\.identifier).filter { !unchanged.contains($0) }
        added = future.compactMap { task in
            guard !unchanged.contains(task.id), let time = task.reminder else { return nil }
            let content = UNMutableNotificationContent()
            content.title = "YouDo"
            content.body = "A task reminder is due."
            content.userInfo = ["scope": scope, "reminder": time]
            let delay = max(1, Date(milliseconds: time).timeIntervalSince(now))
            let trigger = UNTimeIntervalNotificationTrigger(timeInterval: delay, repeats: false)
            return UNNotificationRequest(identifier: task.id, content: content, trigger: trigger)
        }
    }
}

struct WorkspaceView: View {
    let notifications: ReminderDelegate
    @AppStorage("guestWorkspaceEnabled") private var started = false
    @State private var navigation: WorkspaceNavigation
    @State private var model: WorkspaceModel

    init(notifications: ReminderDelegate, model: WorkspaceModel = WorkspaceModel(), selection: String = "today") {
        _navigation = State(initialValue: WorkspaceNavigation(selection: selection))
        self.notifications = notifications
        _model = State(initialValue: model)
    }

    var body: WorkspaceContent {
        WorkspaceContent(model: model, notifications: notifications, navigation: navigation, started: $started)
    }
}

@MainActor @Observable
final class WorkspaceNavigation {
    var compactColumn: NavigationSplitViewColumn = .detail
    var selected: String?
    var taskID: String?
    var title = ""
    var due = Date()
    var query = ""
    var showSuggestions = false
    var showCompleted = false
    var reopening: TaskRecord?
    var showDataSettings = false

    init(selection: String) {
        selected = selection
    }
}

struct SignInButton: View {
    let model: WorkspaceModel
    @State private var presented = false

    var body: some View {
        if !model.signedIn {
            Button("Sign in", action: show)
                .disabled(model.accountBusy)
                .sheet(isPresented: $presented, content: chooser)
        }
    }

    func show() { presented = true }
    func cancel() { presented = false }

    func chooser() -> some View {
        NavigationStack {
            VStack(spacing: 16) {
                SignInOptions(model: model)
                    .disabled(model.accountBusy)
                if let issue = model.accountIssue { Text(issue).foregroundStyle(.secondary) }
            }
            .padding()
            .navigationTitle("Sign in")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel", action: cancel) }
            }
        }
        .presentationDetents([.medium, .large])
    }
}

struct SignInOptions: View {
    let model: WorkspaceModel
    @Environment(\.authorizationController) private var authorizationController

    func signIn(_ provider: String) -> () -> Void {
        { Task { await model.signIn(provider, apple: authorizationController.performRequest) } }
    }

    @ViewBuilder var body: some View {
        if model.accountService == nil {
            Text("Sign-in is unavailable. Set YouDoAccountOrigin in the Xcode scheme to connect to a server.")
        } else if let options = model.options {
            if options.providers.isEmpty { Text("No sign-in methods are available.") }
            ForEach(options.providers, id: \.self) { name in
                if name == "apple" {
                    AppleSignInButton(action: signIn(name)).frame(height: 44)
                } else if let label = ProviderOptions.labels[name] {
                    Button("Continue with " + label, action: signIn(name))
                }
            }
        } else {
            Button("Load sign-in options", action: reloadProviders)
        }
    }

    func reloadProviders() { Task { await model.loadProviders() } }
}

struct WorkspaceContent: View {
    let model: WorkspaceModel
    let notifications: ReminderDelegate
    @Bindable var navigation: WorkspaceNavigation
    @Binding var started: Bool
    @Environment(\.scenePhase) private var phase
    @FocusState private var captureFocused: Bool

    var body: some View {
        Group {
            if !started && !model.signedIn {
                ContentUnavailableView {
                    Label("Welcome to YouDo", systemImage: "checkmark.square")
                } description: {
                    Text(model.accountService == nil
                         ? "Keep your tasks on this device."
                         : "Start on this device or sign in to sync your tasks.")
                } actions: {
                    Button("Use on this device", action: useDevice).buttonStyle(.borderedProminent)
                    if model.accountService != nil {
                        SignInOptions(model: model).disabled(model.accountBusy)
                    }
                    if let issue = model.accountIssue { Text(issue).foregroundStyle(.secondary) }
                }
                .overlay(alignment: .topTrailing) { SignInButton(model: model).padding() }
            } else if let workspace = model.workspace {
                NavigationSplitView(preferredCompactColumn: $navigation.compactColumn) {
                    WorkspaceSidebar(model: model, workspace: workspace, selected: $navigation.selected)
                        .toolbar {
                            ToolbarItemGroup(placement: .topBarTrailing) {
                                Button("Data settings", systemImage: "gearshape", action: showSettings)
                                SignInButton(model: model)
                            }
                        }
                } detail: {
                    NavigationStack {
                        worklist(workspace)
                            .navigationDestination(item: $navigation.taskID, destination: destination)
                    }
                }
            } else if model.loadingAccount {
                ProgressView("Loading your tasks")
            } else {
                ContentUnavailableView {
                    Label("Couldn’t open your tasks", systemImage: "folder")
                } description: {
                    Text(openFailure)
                } actions: {
                    Button("Try again", action: model.open)
                    if model.signedIn {
                        Button("Sign out", action: signOut)
                    }
                }
                .overlay(alignment: .topTrailing) { SignInButton(model: model).padding() }
            }
        }
        .sheet(isPresented: $navigation.showDataSettings, content: settings)
        .task(id: model.accountService?.origin) { await model.loadProviders() }
        .task {
            model.configureAccount()
            if model.hasDeletionRequest { await model.checkDeletion() }
            if model.signedIn { started = true }
            if started, model.workspace == nil { model.open() }
            model.refreshReminders()
        }
        // Restart when the scene activates so an inactive launch cannot suppress later polls.
        .task(id: phase) {
            guard phase == .active else { return }

            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(15)) }
                catch { return }

                model.now = Date()
                model.scheduleSync()
            }
        }
        .task(id: phase == .active ? model.credential?.account.id : nil) {
            if phase == .active { await model.watchChanges() }
        }
        .onChange(of: phase) {
            if phase == .active { model.now = Date(); model.refreshReminders(); model.scheduleSync() }
        }
        .onChange(of: model.signedIn, accountChanged)
        .onChange(of: notifications.destination, openReminderIfReady)
        .onChange(of: model.workspace != nil, openReminderIfReady)
        .overlay {
            if phase != .active { Rectangle().fill(.background).ignoresSafeArea().accessibilityHidden(true) }
        }
    }

    @ViewBuilder func destination(_ id: String) -> some View {
        if let workspace = model.workspace, let task = workspace.tasks.first(where: { $0.id == id }) {
            TaskEditor(task: task, lists: workspace.lists, today: model.today, model: model).id(id)
        } else {
            ContentUnavailableView("Task unavailable", systemImage: "checkmark.square")
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) { SignInButton(model: model) }
                }
        }
    }

    var openFailure: String {
        model.error ?? model.accountIssue ?? "Open your workspace to see your tasks."
    }

    func useDevice() {
        started = true
        model.open()
    }

    func signOut() { Task { await model.signOut() } }
    func showSuggestions() { navigation.showSuggestions = true }
    func hideSuggestions() { navigation.showSuggestions = false }
    func showSettings() { navigation.showDataSettings = true }
    func settings() -> DataSettings { DataSettings(model: model) }

    func openTask(_ task: TaskRecord) -> () -> Void {
        { navigation.taskID = task.id }
    }

    func dismissReminder(_ task: TaskRecord) -> () -> Void {
        { model.dismissReminder(task.id) }
    }

    func reopen(_ task: TaskRecord) -> () -> Void {
        { model.reopen(task.id) }
    }

    func move(_ list: TaskList, to group: String) -> () -> Void {
        { model.group(list.id, in: group) }
    }

    func accountChanged() {
        if model.signedIn { started = true }
        navigation.showSuggestions = false
        navigation.showDataSettings = model.methods?.suggested == true
        navigation.taskID = nil
        navigation.selected = "today"
    }

    func openReminderIfReady() {
        if let task = notifications.takeDestination(scope: model.reminderScope, workspace: model.workspace) {
            navigation.selected = task.listId
            navigation.compactColumn = .detail
            navigation.taskID = task.id
        }
    }

    @ViewBuilder var conflictReview: some View {
        if let conflict = model.itemConflict {
            reviewConflict(conflict)
        }
    }

    func keepEdit() { model.resolveItemConflict(keep: true) }
    func takeCurrent() {
        let target = model.itemConflict?.changes.first
        model.resolveItemConflict(keep: false)
        if let target, target.kind == .list, navigation.selected == target.id,
           model.workspace?.lists.contains(where: { $0.id == target.id }) == false {
            navigation.selected = Builtin.inbox.id
        }
    }
    func useLocal() { model.resolveConflict(useRemote: false) }
    func useRemote() { model.resolveConflict(useRemote: true) }

    @ViewBuilder func reviewConflict(_ conflict: SyncAction) -> some View {
        if conflict.operation == SyncActions.listBundle {
            let name = conflict.changes.first?.desired?["name"].text ?? "Untitled list"
            let count = conflict.changes.filter { $0.kind == .task }.count
            let tasks = count == 1 ? "1 task" : "\(count) tasks"
            Text("Couldn’t upload “" + name + "” and " + tasks + ".")
            let message = conflict.problem == "already_exists"
                ? "A record with the same ID already exists. Discard this upload to keep the server version."
                : "Discarding removes this list and the tasks in this upload. Remaining tasks move to Inbox."
            Text(message).foregroundStyle(.secondary)
            if model.canRetryBundle { Button("Retry upload", action: keepEdit) }
            Button("Discard list and tasks", role: .destructive, action: takeCurrent)
        } else {
            Text("An edit needs your review.").foregroundStyle(.secondary)
            if let value = conflict.changes.first?.desired?["title"].text { Text("Your edit: " + value) }
            if let value = conflict.remote?["title"].text { Text("Current task: " + value) }
            if conflict.operation == "patch", conflict.remote != nil {
                Button("Keep my edit", action: keepEdit)
            }
            Button("Use current version", action: takeCurrent)
        }
    }

    @ViewBuilder func listOptions(_ list: TaskList, workspace: Workspace) -> some View {
        Picker("Sort tasks", selection: sortOrder(list)) {
            sortOptions
        }
        Menu("Move to group") {
            Button("No group", action: move(list, to: ""))
            groupOptions(list, groups: workspace.groups)
        }
    }

    var sortOptions: ForEach<[ListSort], String, some View> {
        ForEach(ListSort.allCases) { Text($0.label).tag($0) }
    }

    func sortOrder(_ list: TaskList) -> Binding<ListSort> {
        Binding(get: { list.sort }, set: { model.sortList(list.id, by: $0) })
    }

    func groupOptions(_ list: TaskList, groups: [ListGroup]) -> ForEach<[ListGroup], String, some View> {
        ForEach(groups) { group in
            Button(group.name, action: move(list, to: group.id))
        }
    }

    func selectSuggestion(_ task: TaskRecord) -> () -> Void {
        { model.selectToday(task.id) }
    }

    var proposedTasks: [(TaskRecord, String)] {
        model.workspace?.suggestions(now: model.now, dates: model.dates) ?? []
    }

    func suggestions() -> some View {
        NavigationStack {
            List {
                let proposed = proposedTasks
                if proposed.isEmpty { Text("No more suggestions.").foregroundStyle(.secondary) }
                ForEach(proposed, id: \.0.id, content: suggestion)
            }
            .navigationTitle("Suggestions")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Done", action: hideSuggestions) }
                ToolbarItem(placement: .topBarTrailing) { SignInButton(model: model) }
            }
        }
    }

    func suggestion(_ item: (TaskRecord, String)) -> some View {
        Button(action: selectSuggestion(item.0)) {
            VStack(alignment: .leading) { Text(item.0.title); Text(item.1).font(.caption) }
        }
    }

    func toggleCompletion(_ task: TaskRecord) -> () -> Void {
        {
            if task.completedAt == nil {
                model.complete(task.id)
            } else if task.successorId != nil {
                navigation.reopening = task
            } else {
                model.reopen(task.id)
            }
        }
    }

    var selectedView: String { navigation.selected ?? "today" }

    func dayOrToday(_ date: Date?) -> String {
        date.map(model.dates.day) ?? model.today
    }

    func completedRows(_ tasks: [TaskRecord]) -> ForEach<[TaskRecord], String, some View> {
        ForEach(tasks) { row($0) }
    }

    private func worklist(_ workspace: Workspace) -> some View {
        let view = selectedView
        let list = workspace.lists.first { $0.id == view }
        let tasks = workspace.visibleTasks(view: view, sort: list?.sort ?? .manual, query: navigation.query,
                                           today: model.today, dates: model.dates)
        let done = tasks.filter { $0.completedAt != nil }
        return List {
            if view == "search" {
                TextField("Search tasks", text: $navigation.query).autocorrectionDisabled()
            } else if view != "completed" {
                Section {
                    HStack {
                        TextField("Add a task", text: $navigation.title)
                            .focused($captureFocused)
                            .submitLabel(.done)
                            .onSubmit(add(to: view))

                        Button("Add task", systemImage: "plus", action: add(to: view))
                            .labelStyle(.iconOnly)
                            .buttonStyle(.borderedProminent)
                            .buttonBorderShape(.circle)
                            .controlSize(.large)
                            .tint(.blue)
                            .disabled(!hasText(navigation.title))
                    }
                    if view == "upcoming" { DatePicker("Due date", selection: $navigation.due, displayedComponents: .date) }
                    ForEach(workspace.matchingTasks(tasks, title: navigation.title), content: taskMatch)
                }
            }
            if let error = model.error { Text(error).foregroundStyle(.red) }
            if let issue = model.accountIssue { Text(issue).foregroundStyle(.secondary) }
            if model.conflict != nil {
                Section("Review conflicting edits") {
                    Text("An edit was made on this device and on another device.")
                    Button("Keep this device version", action: useLocal)
                    Button("Use synced version", action: useRemote)
                }
            }
            conflictReview
            if model.canUndo { Button("Undo", action: model.undoEdit) }
            let reminders = workspace.tasks.filter {
                $0.completedAt == nil && $0.reminderDismissed != true && ($0.reminder ?? .max) <= model.now.milliseconds
            }
            if view == "today", !reminders.isEmpty {
                Section("Reminders") {
                    ForEach(reminders) { task in
                        Button(task.title, action: openTask(task))
                        Button("Dismiss reminder", action: dismissReminder(task))
                    }
                }
            }
            if view == "upcoming" {
                let tomorrow = dayOrToday(model.dates.calendar.date(byAdding: .day, value: 1, to: model.now))
                ForEach(["Overdue", "Today", "Tomorrow", "Later"], id: \.self) { section in
                    let rows = tasks.filter { task in
                        let day = task.scheduledDay(model.dates)
                        return section == (day < model.today ? "Overdue" : day == model.today ? "Today" : day == tomorrow ? "Tomorrow" : "Later")
                    }
                    if !rows.isEmpty { Section(section) { ForEach(rows) { row($0) } } }
                }
            } else if view == "completed" || view == "search" {
                ForEach(tasks) { row($0) }
            } else {
                ForEach(tasks.filter { $0.completedAt == nil }) { row($0) }
                if !done.isEmpty {
                    DisclosureGroup("Completed (\(done.count))", isExpanded: $navigation.showCompleted) {
                        completedRows(done)
                    }
                }
            }
            if tasks.isEmpty { Text(view == "search" ? "Search titles, notes, and steps." : "No tasks here yet.").foregroundStyle(.secondary) }
        }
        .listStyle(.insetGrouped)
        .navigationTitle(list?.name ?? Builtin(rawValue: view)?.title ?? "Search")
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if view == "today" { Button("Suggestions", action: showSuggestions) }
                if model.signedIn {
                    Button("Sync now", systemImage: "arrow.triangle.2.circlepath", action: model.scheduleSync)
                        .disabled(model.accountBusy)
                }
                if let list {
                    Menu("List options", systemImage: "ellipsis.circle") {
                        listOptions(list, workspace: workspace)
                    }
                }
                SignInButton(model: model)
            }
        }
        .sheet(isPresented: $navigation.showSuggestions, content: suggestions)
        .confirmationDialog("Reopen repeating task?", isPresented: $navigation.reopening.isPresented(),
                            presenting: navigation.reopening, actions: reopenAction, message: reopenMessage)
    }

    func reopenAction(_ task: TaskRecord) -> some View {
        Button("Reopen task", role: .destructive, action: reopen(task))
    }

    func reopenMessage(_ task: TaskRecord) -> Text {
        Text("Remove the next occurrence of \(task.title) and reopen this task?")
    }

    func togglePriority(_ task: TaskRecord) -> () -> Void {
        { model.togglePriority(task.id) }
    }

    private func taskMatch(_ task: TaskRecord) -> some View {
        HStack {
            Button(action: openTask(task)) {
                Text(task.title)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            }
            if task.completedAt != nil {
                Button("Reopen", action: toggleCompletion(task))
                    .accessibilityLabel("Reopen \(task.title)")
            }
        }
        .buttonStyle(.borderless)
    }

    private func row(_ task: TaskRecord) -> some View {
        HStack(spacing: 8) {
            Button(action: toggleCompletion(task)) {
                Image(systemName: task.completedAt == nil ? "square" : "checkmark.square.fill")
                    .frame(minWidth: 44, minHeight: 44)
            }
            .accessibilityLabel(task.completedAt == nil ? "Complete \(task.title)" : "Reopen \(task.title)")
            Button(action: openTask(task)) {
                VStack(alignment: .leading) {
                    Text(task.title).foregroundStyle(.primary)
                    if !task.due.isEmpty { Text((task.due < model.today && task.completedAt == nil ? "Overdue · " : "Due ") + task.due)
                        .font(.caption).foregroundStyle(.secondary) }
                    if !task.steps.isEmpty { Text("\(task.steps.filter(\.done).count) of \(task.steps.count) steps")
                        .font(.caption).foregroundStyle(.secondary) }
                }.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            }
            Button(action: togglePriority(task)) {
                Image(systemName: task.priority ? "flag.fill" : "flag").frame(minWidth: 44, minHeight: 44)
            }
            .accessibilityLabel(task.priority ? "Clear priority for \(task.title)" : "Set priority for \(task.title)")
        }
        .buttonStyle(.borderless)
    }

    func add(to view: String) -> () -> Void {
        {
            if model.addTask(navigation.title, to: view, due: navigation.due) {
                navigation.title = ""
                captureFocused = true
            }
        }
    }
}

@MainActor @Observable
final class ListPrompts {
    enum Creation { case list, group }

    var creating: Creation?
    var name = ""
    var renaming: TaskList?
    var removing: TaskList?
    var deletingContents: TaskList?

    func cancelCreation() { creating = nil }
    func cancelRename() { renaming = nil }
    func cancelDeletion() { deletingContents = nil }

    func begin(_ creation: Creation) {
        name = ""
        creating = creation
    }

    func rename(_ list: TaskList) {
        name = list.name
        renaming = list
    }
}

extension Binding {
    func isPresented<T: Sendable>() -> Binding<Bool> where Value == T? {
        Binding<Bool>(get: { wrappedValue != nil }, set: {
            if !$0 { wrappedValue = nil }
        })
    }
}

struct WorkspaceSidebar: View {
    let model: WorkspaceModel
    let workspace: Workspace
    @Binding var selected: String?
    @State private var prompts = ListPrompts()

    var body: ListMenu {
        ListMenu(model: model, workspace: workspace, selected: $selected, prompts: prompts)
    }
}

struct ListMenu: View {
    let model: WorkspaceModel
    let workspace: Workspace
    @Binding var selected: String?
    @Bindable var prompts: ListPrompts

    var body: some View {
        sidebarList(workspace)
            .navigationTitle("Lists")
            .toolbar {
                Menu("Add", systemImage: "plus") {
                    Button("New list", action: begin(.list))
                    Button("New group", action: begin(.group))
                }
            }
            .alert(prompts.creating == .group ? "New group" : "New list",
                   isPresented: $prompts.creating.isPresented()) {
                TextField("Name", text: $prompts.name)
                Button("Cancel", role: .cancel, action: prompts.cancelCreation)
                Button("Create", action: create).disabled(!hasText(prompts.name))
            }
            .alert("Rename list", isPresented: $prompts.renaming.isPresented(),
                   presenting: prompts.renaming, actions: renameActions)
            .confirmationDialog("Delete list?", isPresented: $prompts.removing.isPresented(),
                                presenting: prompts.removing, actions: removalActions, message: removalMessage)
            .alert("Delete list and tasks?", isPresented: $prompts.deletingContents.isPresented(),
                   presenting: prompts.deletingContents, actions: deleteActions, message: deleteMessage)
    }

    func begin(_ creation: ListPrompts.Creation) -> () -> Void {
        { prompts.begin(creation) }
    }

    func create() {
        if prompts.creating == .group {
            model.createGroup(prompts.name)
        } else if let id = model.createList(prompts.name) {
            selected = id
        }
    }

    @ViewBuilder func renameActions(_ list: TaskList) -> some View {
        TextField("List name", text: $prompts.name)
        Button("Cancel", role: .cancel, action: prompts.cancelRename)
        Button("Save name", action: saveName(list)).disabled(!hasText(prompts.name))
    }

    func saveName(_ list: TaskList) -> () -> Void {
        { model.renameList(list.id, to: prompts.name) }
    }

    @ViewBuilder func removalActions(_ list: TaskList) -> some View {
        Button("Move tasks to Inbox", action: remove(list, to: "inbox"))
        destinationButtons(list)
        Button("Delete list and tasks", role: .destructive, action: confirmDeletion(list))
    }

    func destinationButtons(_ list: TaskList) -> ForEach<[TaskList], String, some View> {
        ForEach(destinations(for: list)) { target in
            Button("Move tasks to \(target.name)", action: remove(list, to: target.id))
        }
    }

    func destinations(for list: TaskList) -> [TaskList] {
        workspace.lists.filter { $0.id != list.id }
    }

    func confirmDeletion(_ list: TaskList) -> () -> Void {
        { prompts.deletingContents = list }
    }

    func removalMessage(_ list: TaskList) -> Text {
        Text("Choose what happens to the tasks in \(list.name).")
    }

    @ViewBuilder func deleteActions(_ list: TaskList) -> some View {
        Button("Cancel", role: .cancel, action: prompts.cancelDeletion)
        Button("Delete list and tasks", role: .destructive, action: remove(list, to: nil))
    }

    func deleteMessage(_ list: TaskList) -> Text {
        Text("This will delete \(list.name) and every task in it.")
    }

    func remove(_ list: TaskList, to target: String?) -> () -> Void {
        {
            if model.removeList(list.id, moveTo: target), selected == list.id {
                selected = target ?? "inbox"
            }
        }
    }

    private func sidebarList(_ workspace: Workspace) -> some View {
        List(selection: $selected) {
            Section("Workspace") {
                ForEach(Builtin.allCases) { view in
                    NavigationLink(value: view.id) { Label(view.title, systemImage: view.icon) }
                }
                NavigationLink(value: "search") { Label("Search", systemImage: "magnifyingglass") }
            }
            Section("Lists") {
                ForEach(workspace.lists.filter { $0.groupId.isEmpty }) { list in
                    sidebarRow(list)
                }
                ForEach(workspace.groups) { group in
                    DisclosureGroup(group.name) {
                        groupedLists(group)
                    }.contextMenu {
                        Button("Ungroup lists", action: ungroup(group))
                    }
                }
            }
        }
    }

    func groupedLists(_ group: ListGroup) -> ForEach<[TaskList], String, some View> {
        ForEach(workspace.lists.filter { $0.groupId == group.id }) { list in
            sidebarRow(list)
        }
    }

    func ungroup(_ group: ListGroup) -> () -> Void {
        { model.ungroup(group.id) }
    }

    private func sidebarRow(_ list: TaskList) -> some View {
        NavigationLink(value: list.id) { Text(list.name) }
            .contextMenu { listActions(list) }
    }

    @ViewBuilder func listActions(_ list: TaskList) -> some View {
        Button("Rename list", action: rename(list))
        Button("Move list up", action: move(list, direction: -1))
        Button("Move list down", action: move(list, direction: 1))
        Button("Delete list", role: .destructive, action: requestRemoval(list))
    }

    func rename(_ list: TaskList) -> () -> Void {
        { prompts.rename(list) }
    }

    func move(_ list: TaskList, direction: Int) -> () -> Void {
        { model.moveList(list, direction: direction) }
    }

    func requestRemoval(_ list: TaskList) -> () -> Void {
        { prompts.removing = list }
    }
}
