import AuthenticationServices
import CryptoKit
import Network
import SwiftUI
import UserNotifications

@MainActor @Observable
final class WorkspaceModel {
    enum PendingEdits { case keep, discard }
    enum History { case record, skip }
    enum Permission { case request, check }
    enum DeletionCheck { case verify, status }
    enum ConflictChoice { case device, server }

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
    private var rerunSync = false
    private enum SyncSource { case foreground, background, connectivity }
    private var foregroundSync = false
    private var localEditSerial = 0
    private var monitor: NWPathMonitor?
    var itemConflict: SyncAction? { replica?.actions.first { $0.problem != nil } }
    var canRetryBundle: Bool { itemConflict.map(SyncCoordinator.canRetryBundle) == true }
    var hasPendingEdits: Bool { replica?.actions.isEmpty == false }
    var canUndo: Bool { undo != nil || syncUndo != nil }
    var now = Date()
    private var store: WorkspaceDatabase?
    private(set) var accountService: AccountService?
    private(set) var credential: NativeCredential?
    private let uploadLease = UploadLease()
    private var syncTask: Task<Void, Never>?
    private var refreshTask: Task<Void, Never>?
    var accountIssue: String?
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
            if hasPendingEdits {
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

    func checkDeletion(check: DeletionCheck = .status) async {
        guard let accountService, let deletionEntry, hasDeletionRequest, !accountBusy else { return }
        accountBusy = true
        defer { accountBusy = false }
        do {
            guard let data = try deletionEntry.read() else { return }
            let saved = try JSONDecoder().decode(SavedDeletion.self, from: data)
            if check == .verify {
                await confirmDeletion(saved, with: accountService)
            } else {
                try await completeDeletion(saved, with: accountService, entry: deletionEntry)
            }
        } catch AccountError.status(HTTPStatus.notFound) {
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
        let scope = cacheAccount(saved.account, origin: service.origin)
        try WorkspaceDatabase.deleteAccount(scope)
        ListPreference(scope: scope).clear()
        try entry.clear()
        hasDeletionRequest = false
        deletionMessage = result.appleRevoked == false
            ? "Account deleted. Remove YouDo under Sign in with Apple in Settings to disconnect Apple access."
            : "Account deleted."
    }

    func signOut(pendingEdits: PendingEdits = .keep) async {
        guard let credential, let accountService, !accountBusy else { return }
        accountBusy = true
        defer { accountBusy = false }
        do {
            if pendingEdits == .discard {
                syncTask?.cancel()
                await syncTask?.value
                syncTask = nil
                uploadLease.end()
            }

            // Keep the queue intact until the server confirms sign-out.
            try await accountService.signOut(credential)
            if pendingEdits == .discard, let itemStore {
                try itemStore.discardPending()
                let current = try itemStore.load()
                replica = current
                workspace = current.baseline == nil ? workspace : try current.workspace()
                syncUndo = nil
            }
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
        rerunSync = false
        monitor?.cancel()
        monitor = nil
        credential = nil
        accountIssue = nil
        workspace = nil
        store = nil
        undo = nil
    }

    private var needsUpload: Bool {
        replica?.needsUpload == true
    }

    enum UploadAccess { case locked, available }

    func runUpload(_ window: any UploadWindow) {
        startUpload(window, access: UIApplication.shared.isProtectedDataAvailable ? .available : .locked)
    }

    // Schedule recovery before opening protected data or attempting the network.
    func startUpload(_ window: any UploadWindow, access: UploadAccess) {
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
        guard signedIn, let itemCoordinator else { return }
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
                await syncItems(itemCoordinator)
            } while rerunSync && !Task.isCancelled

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
        itemCoordinator = SyncCoordinator(transport: transport, store: local)
        if current.baseline != nil { workspace = try current.workspace() }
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
            if current.nextUpload != nil { rerunSync = true }
            if let confirmed { workspace = confirmed }
            accountIssue = nil
            refreshReminders()
        } catch is CancellationError {
            return
        } catch let failure as SyncHTTPError where failure.status == HTTPStatus.unauthorized {
            if !Task.isCancelled { lockExpiredSession() }
        } catch {
            if !Task.isCancelled {
                accountIssue = workspace == nil ? "Couldn’t load your account. Try again when connected."
                    : "Couldn’t sync. Your edits are saved on this device."
            }
        }
    }

    func addDeviceTasks(_ source: Workspace) -> Bool {
        change(intent: .transfer("mergeGuest", nil), history: itemStore == nil ? .record : .skip) { current in
            current = try current.addingGuestWorkspace(source)
        }
    }

    func importWorkspace(_ incoming: Workspace, raw: SyncValue? = nil) -> Bool {
        change(intent: .transfer("mergeBackup", raw), history: itemStore == nil ? .record : .skip) { current in
            current = try current.addingBackup(incoming)
        }
    }

    func resolveItemConflict(choice: ConflictChoice) {
        guard let itemStore, var action = itemConflict else { return }
        do {
            if choice == .device && canRetryBundle {
                // Keep every edit and rebuild the upload against the latest revision.
                action.id = UUID()
                action.frozen = nil
                action.problem = nil
                action.headRetries = nil
                action.expirationRetries = nil
                action.retries = 0
                action.networkAttempts = nil
                action.retryDate = nil
                try itemStore.update(action)
            } else if choice == .device {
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
                action.networkAttempts = nil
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
                let store = try WorkspaceDatabase.open(account: cacheAccount(credential.account.id, origin: accountService.origin))
                self.store = store
                let itemStore = AccountSyncStore(backing: store)
                if itemCoordinator == nil {
                    try openItemSync(itemStore, transport: accountService.transport(for: credential))
                }
                accountIssue = nil
                scheduleSync(source)
            } else {
                let store = try WorkspaceDatabase.open(account: testGuestAccount ?? "guest")
                workspace = try store.load()
                self.store = store
            }
            error = nil
        } catch {
            self.error = "Your workspace couldn’t be opened. Try again."
        }
    }

    @discardableResult
    func change(intent: SyncIntent? = nil, history: History = .skip, _ update: (inout Workspace) throws -> Void) -> Bool {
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
                    syncUndo = history == .record ? saved : nil
                    scheduleSync()
                }
            } else {
                try store.save(after)
                workspace = after
            }
            error = nil
            undo = history == .record && itemStore == nil ? before : nil
            refreshReminders()
            return true
        } catch WorkspaceError.changed {
            error = "This task changed. Open it again to see the latest version."
        } catch {
            self.error = "Changes couldn’t be saved. Try again."
        }
        return false
    }

    // Give each test workspace a writable onboarding preference across launches.
    var guestStartKey: String {
        let key = "guestWorkspaceEnabled"
        guard let testGuestAccount else { return key }
        return key + "." + testGuestAccount
    }

    var listPreference: ListPreference { ListPreference(scope: testGuestAccount ?? reminderScope) }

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
        change(intent: .removeList(id, target), history: .record) { $0.removeList(id, moveTo: target) }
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
        change(intent: .completion(id, dates.calendar.timeZone), history: .record) {
            $0.complete(id, now: now, dates: dates)
        }
    }

    func reopen(_ id: String) {
        change(intent: .completion(id, dates.calendar.timeZone), history: .record) {
            try $0.reopen(id)
        }
    }

    func refreshReminders(permission: Permission = .check) {
        refreshTask?.cancel()
        refreshTask = Task {
            await updateReminders(using: UNUserNotificationCenter.current(), permission: permission)
        }
    }

    func updateReminders(using center: any ReminderCenter, permission: Permission) async {
        if permission == .request, await center.reminderAuthorization() == .notDetermined {
            _ = try? await center.requestAuthorization(options: [.alert, .sound])
        }
        let status = await center.reminderAuthorization()
        let pending = await center.pendingNotificationRequests()
        guard !Task.isCancelled else { return }
        guard status == .authorized || status == .provisional else {
            center.cancelReminders(withIdentifiers: pending.map(\.identifier))
            return
        }
        let plan = ReminderPlan(workspace: workspace, scope: reminderScope, pending: pending, now: Date())
        center.cancelReminders(withIdentifiers: plan.removed)
        for request in plan.added {
            guard !Task.isCancelled else { return }
            do { try await center.add(request) }
            catch { self.error = "Couldn’t schedule a reminder. Check notification settings." }
        }
    }
}

struct ListPreference {
    private let key: String

    init(scope: String) {
        key = "selectedList." + scope
    }

    func read() -> String? { UserDefaults.standard.string(forKey: key) }
    func save(_ id: String) { UserDefaults.standard.set(id, forKey: key) }
    func clear() { UserDefaults.standard.removeObject(forKey: key) }
}
