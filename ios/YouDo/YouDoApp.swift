import CryptoKit
import Network
import SwiftUI
import UserNotifications

@main
struct YouDoApp: App {
    @UIApplicationDelegateAdaptor(ReminderDelegate.self) private var notifications

    var body: some Scene {
        WindowGroup { WorkspaceView(notifications: notifications).tint(Color(red: 0.08, green: 0.37, blue: 0.35)) }
    }
}

@MainActor @Observable
final class ReminderDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    var destination: String?
    var destinationScope: String?

    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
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
    var workspace: Workspace?
    var error: String?
    var undo: Workspace?
    private var syncUndo: SyncAction?
    private var itemStore: AccountSyncStore?
    private var itemCoordinator: SyncCoordinator?
    private var replica: SyncReplica?
    private var checkedItemSync = false
    private var rerunSync = false
    private var localEditSerial = 0
    private var monitor: NWPathMonitor?
    var itemConflict: SyncAction? { replica?.actions.first { $0.problem != nil } }
    var hasPendingEdits: Bool { replica?.actions.isEmpty == false }
    var usesItemSync: Bool { itemStore != nil }
    var canUndo: Bool { undo != nil || syncUndo != nil }
    var now = Date()
    private var store: GuestStore?
    private(set) var accountService: AccountService?
    private(set) var credential: NativeCredential?
    private var accountCache: AccountCache?
    private var syncTask: Task<Void, Never>?
    private var refreshTask: Task<Void, Never>?
    var accountIssue: String?
    var conflict: AccountCache?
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

    func configureAccount() {
        guard accountService == nil, testGuestAccount == nil,
              let configured = UserDefaults.standard.string(forKey: "YouDoAccountOrigin")
                ?? Self.defaultAccountOrigin,
              let origin = URL(string: configured), origin.scheme == "https", origin.host() != nil,
              origin.path.isEmpty || origin.path.range(of: #"\A/[a-z][a-z0-9-]{0,31}\z"#, options: .regularExpression) != nil,
              origin.user == nil, origin.password == nil, origin.query == nil, origin.fragment == nil
        else { return }
        accountService = AccountService(origin: origin)
        do {
            credential = try CredentialStore.load(origin: origin)
            hasDeletionRequest = try deletionEntry?.read() != nil
        }
        catch { accountIssue = "Your saved sign-in couldn’t be read. Try signing in again." }
    }

    func signIn(_ provider: String) async {
        guard let accountService, !accountBusy else { return }
        accountBusy = true
        accountIssue = nil
        defer { accountBusy = false }
        do {
            let candidate = try await accountService.signIn(provider: provider)
            try CredentialStore.save(candidate, origin: accountService.origin)
            clearAccount()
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
                syncTask = nil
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

    func scheduleSync() {
        guard signedIn, store != nil, conflict == nil else { return }
        if syncTask != nil { rerunSync = true; return }
        syncTask = Task {
            repeat {
                rerunSync = false
                await syncAccount()
            } while rerunSync && !Task.isCancelled
            if !Task.isCancelled { syncTask = nil }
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
            Task { @MainActor in self?.scheduleSync() }
        }
        monitor.start(queue: DispatchQueue(label: "com.getyoudo.sync-connectivity"))
        self.monitor = monitor
    }

    private func syncItems(_ coordinator: SyncCoordinator) async {
        do {
            let original = localEditSerial
            let (current, confirmed) = try await coordinator.syncProjection()
            try Task.checkCancellation()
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
            let transport = SyncTransport(origin: accountService.origin, credential: credential)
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
            try Task.checkCancellation()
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
            if keep {
                guard action.operation == "patch", let old = action.changes.first, let remote = action.remote,
                      let desired = old.desired else { return }
                var fields = remote.fields
                for key in Set(old.original?.fields.keys.map { $0 } ?? []).union(desired.fields.keys)
                where old.original?[key] != desired[key] {
                    fields[key] = desired[key]
                }
                action.changes = [SyncEdit(kind: old.kind, id: old.id, original: remote, desired: .object(fields))]
                action.id = UUID()
                action.frozen = nil
                action.problem = nil
                action.retries = 0
                try itemStore.update(action)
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
                for edit in action.changes where edit.desired != nil {
                    let actual = try workspace.syncRecord(edit.kind, id: edit.id)
                    let intended = edit.desired?.fields ?? [:]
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

    func open() {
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
                    try openItemSync(itemStore, transport: SyncTransport(origin: accountService.origin, credential: credential))
                }
                accountIssue = nil
                scheduleSync()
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

    func refreshReminders(requestPermission: Bool = false) {
        refreshTask?.cancel()
        refreshTask = Task {
            let center = UNUserNotificationCenter.current()
            if requestPermission, await center.notificationSettings().authorizationStatus == .notDetermined {
                _ = try? await center.requestAuthorization(options: [.alert, .sound])
            }
            let status = await center.notificationSettings().authorizationStatus
            let pending = await center.pendingNotificationRequests()
            guard !Task.isCancelled else { return }
            guard status == .authorized || status == .provisional else {
                center.removePendingNotificationRequests(withIdentifiers: pending.map(\.identifier))
                return
            }
            let future = (workspace?.tasks ?? []).filter {
                $0.completedAt == nil && ($0.reminder ?? 0) > Date().milliseconds
            }.sorted { ($0.reminder ?? 0) < ($1.reminder ?? 0) }.prefix(60)
            let wanted = Dictionary(uniqueKeysWithValues: future.map { ($0.id, $0.reminder ?? 0) })
            let unchanged = Set(pending.compactMap { request -> String? in
                guard request.content.userInfo["scope"] as? String == reminderScope,
                      let time = request.content.userInfo["reminder"] as? Int64,
                      time == wanted[request.identifier] else { return nil }
                return request.identifier
            })
            center.removePendingNotificationRequests(withIdentifiers: pending.map(\.identifier).filter { !unchanged.contains($0) })
            for task in future where !unchanged.contains(task.id) {
                guard !Task.isCancelled else { return }
                guard let time = task.reminder else { continue }
                let content = UNMutableNotificationContent()
                content.title = "YouDo"
                content.body = "A task reminder is due."
                content.userInfo = ["scope": reminderScope, "reminder": time]
                let trigger = UNTimeIntervalNotificationTrigger(timeInterval: max(1, Date(milliseconds: time).timeIntervalSinceNow), repeats: false)
                try? await center.add(UNNotificationRequest(identifier: task.id, content: content, trigger: trigger))
            }
        }
    }
}

struct WorkspaceView: View {
    let notifications: ReminderDelegate
    @AppStorage("guestWorkspaceEnabled") private var started = false
    @Environment(\.scenePhase) private var phase
    @State private var model = WorkspaceModel()
    @State private var compactColumn: NavigationSplitViewColumn = .detail
    @State private var selected: String? = "today"
    @State private var taskID: String?
    @State private var title = ""
    @State private var due = Date()
    @State private var query = ""
    @State private var showSuggestions = false
    @State private var newItem: String?
    @State private var itemName = ""
    @State private var showCompleted = false
    @State private var reopening: TaskRecord?
    @State private var showSignOut = false
    @State private var showDataSettings = false
    @State private var listToRename: TaskList?
    @State private var listToDelete: TaskList?
    @State private var deleteContents: TaskList?
    @State private var renameName = ""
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
                    Button("Use on this device") { started = true; model.open() }.buttonStyle(.borderedProminent)
                    if model.accountService != nil {
                        Button("Continue with Apple") { Task { await model.signIn("apple") } }.disabled(model.accountBusy)
                        Button("Continue with Microsoft") { Task { await model.signIn("microsoft") } }.disabled(model.accountBusy)
                    }
                    if let issue = model.accountIssue { Text(issue).foregroundStyle(.secondary) }
                }
            } else if let workspace = model.workspace {
                NavigationSplitView(preferredCompactColumn: $compactColumn) {
                    sidebar(workspace)
                } detail: {
                    NavigationStack {
                        worklist(workspace)
                            .navigationDestination(item: $taskID) { id in
                                if let task = model.workspace?.tasks.first(where: { $0.id == id }) {
                                    TaskEditor(task: task, lists: model.workspace?.lists ?? [], today: model.today, model: model)
                                        .id(id)
                                } else {
                                    ContentUnavailableView("Task unavailable", systemImage: "checkmark.square")
                                }
                            }
                    }
                }
            } else if model.loadingAccount {
                ProgressView("Loading your tasks")
            } else {
                ContentUnavailableView {
                    Label("Couldn’t open your tasks", systemImage: "folder")
                } description: {
                    Text(model.error ?? model.accountIssue ?? "Open your workspace to see your tasks.")
                } actions: {
                    Button("Try again", action: model.open)
                    if model.signedIn {
                        Button("Sign out") { Task { await model.signOut() } }
                    }
                }
            }
        }
        .task {
            model.configureAccount()
            if model.hasDeletionRequest { await model.checkDeletion() }
            if model.signedIn { started = true }
            if started, model.workspace == nil { model.open() }
            model.refreshReminders()
            while !Task.isCancelled {
                do {
                    try await Task.sleep(for: .seconds(15))
                    if phase == .active { model.now = Date(); model.scheduleSync() }
                }
                catch { break }
            }
        }
        .onChange(of: phase) {
            if phase == .active { model.now = Date(); model.refreshReminders(); model.scheduleSync() }
        }
        .onChange(of: model.signedIn) {
            if model.signedIn { started = true }
            taskID = nil
            selected = "today"
        }
        .onChange(of: notifications.destination) { openReminderIfReady() }
        .onChange(of: model.workspace != nil) { openReminderIfReady() }
        .overlay {
            if phase != .active { Rectangle().fill(.background).ignoresSafeArea().accessibilityHidden(true) }
        }
    }

    private func openReminderIfReady() {
        guard notifications.destinationScope == model.reminderScope, let destination = notifications.destination, let workspace = model.workspace else { return }
        notifications.destination = nil
        if let task = workspace.tasks.first(where: { $0.id == destination && $0.completedAt == nil }) {
            selected = task.listId
            compactColumn = .detail
            taskID = task.id
        }
    }

    private func sidebar(_ workspace: Workspace) -> some View {
        sidebarList(workspace)
        .navigationTitle("Lists")
        .toolbar {
            Menu("Add", systemImage: "plus") {
                Button("New list") { itemName = ""; newItem = "list" }
                Button("New group") { itemName = ""; newItem = "group" }
            }
        }
        .alert(newItem == "group" ? "New group" : "New list", isPresented: Binding(
            get: { newItem != nil }, set: { if !$0 { newItem = nil } }
        )) {
            TextField("Name", text: $itemName)
            Button("Cancel", role: .cancel) {}
            Button("Create") {
                let value = itemName.trimmingCharacters(in: .whitespacesAndNewlines)
                guard hasText(value) else { return }
                if newItem == "group" {
                    let group = ListGroup(name: value)
                    model.change(intent: .edit(.group, group.id)) { $0.groups.append(group) }
                }
                else {
                    let list = TaskList(name: value)
                    if model.change(intent: .edit(.list, list.id), { $0.lists.append(list) }) { selected = list.id }
                }
            }.disabled(!hasText(itemName))
        }
        .alert("Rename list", isPresented: Binding(
            get: { listToRename != nil }, set: { if !$0 { listToRename = nil } }
        ), presenting: listToRename) { list in
            TextField("List name", text: $renameName)
            Button("Cancel", role: .cancel) {}
            Button("Save name") {
                let name = renameName.trimmingCharacters(in: .whitespacesAndNewlines)
                guard hasText(name) else { return }
                model.change(intent: .edit(.list, list.id)) { data in
                    if let index = data.lists.firstIndex(where: { $0.id == list.id }) { data.lists[index].name = name }
                }
            }.disabled(!hasText(renameName))
        }
        .confirmationDialog("Delete list?", isPresented: Binding(
            get: { listToDelete != nil }, set: { if !$0 { listToDelete = nil } }
        ), presenting: listToDelete) { list in
            Button("Move tasks to Inbox") { removeList(list, moveTo: "inbox") }
            ForEach(workspace.lists.filter { $0.id != list.id }) { target in
                Button("Move tasks to \(target.name)") { removeList(list, moveTo: target.id) }
            }
            Button("Delete list and tasks", role: .destructive) { deleteContents = list }
        } message: { list in
            Text("Choose what happens to the tasks in \(list.name).")
        }
        .alert("Delete list and tasks?", isPresented: Binding(
            get: { deleteContents != nil }, set: { if !$0 { deleteContents = nil } }
        ), presenting: deleteContents) { list in
            Button("Cancel", role: .cancel) {}
            Button("Delete list and tasks", role: .destructive) { removeList(list, moveTo: nil) }
        } message: { list in
            Text("This will delete \(list.name) and every task in it.")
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
                        ForEach(workspace.lists.filter { $0.groupId == group.id }) { list in
                            sidebarRow(list)
                        }
                    }.contextMenu {
                        Button("Ungroup lists") {
                            model.change(intent: .removeGroup(group.id)) { data in
                                data.groups.removeAll { $0.id == group.id }
                                for index in data.lists.indices where data.lists[index].groupId == group.id {
                                    data.lists[index].groupId = ""
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func sidebarRow(_ list: TaskList) -> some View {
        NavigationLink(value: list.id) { Text(list.name) }
            .contextMenu { listActions(list) }
    }

    @ViewBuilder private func listActions(_ list: TaskList) -> some View {
        Button("Rename list") { renameName = list.name; listToRename = list }
        Button("Move list up") { moveList(list, direction: -1) }
        Button("Move list down") { moveList(list, direction: 1) }
        Button("Delete list", role: .destructive) { listToDelete = list }
    }

    private func moveList(_ list: TaskList, direction: Int) {
        model.change(intent: .reorder(.list, list.id)) { data in
            let siblings = data.lists.indices.filter { data.lists[$0].groupId == list.groupId }
            guard let position = siblings.firstIndex(where: { data.lists[$0].id == list.id }),
                  siblings.indices.contains(position + direction) else { return }
            data.lists.swapAt(siblings[position], siblings[position + direction])
        }
    }

    private func removeList(_ list: TaskList, moveTo target: String?) {
        if model.change(intent: .removeList(list.id, target), undoable: true, { data in
            if let target {
                for index in data.tasks.indices where data.tasks[index].listId == list.id {
                    data.tasks[index].listId = target
                }
            } else {
                data.tasks.removeAll { $0.listId == list.id }
            }
            data.lists.removeAll { $0.id == list.id }
        }), selected == list.id { selected = target ?? "inbox" }
    }

    private func worklist(_ workspace: Workspace) -> some View {
        let view = selected ?? "today"
        let list = workspace.lists.first { $0.id == view }
        let tasks = visibleTasks(workspace, view: view, sort: list?.sort ?? .manual)
        let done = tasks.filter { $0.completedAt != nil }
        return List {
            if view == "search" {
                TextField("Search tasks", text: $query).autocorrectionDisabled()
            } else if view != "completed" {
                Section {
                    TextField("Add a task", text: $title)
                        .focused($captureFocused)
                        .submitLabel(.done)
                        .onSubmit { add(to: view) }
                    if view == "upcoming" { DatePicker("Due date", selection: $due, displayedComponents: .date) }
                    Button("Add task") { add(to: view) }.disabled(!hasText(title))
                }
            }
            if let error = model.error { Text(error).foregroundStyle(.red) }
            if let issue = model.accountIssue { Text(issue).foregroundStyle(.secondary) }
            if model.conflict != nil {
                Section("Review conflicting edits") {
                    Text("An edit was made on this device and on another device.")
                    Button("Keep this device version") { model.resolveConflict(useRemote: false) }
                    Button("Use synced version") { model.resolveConflict(useRemote: true) }
                }
            }
            if let conflict = model.itemConflict {
                Text("An edit needs your review.").foregroundStyle(.secondary)
                if let value = conflict.changes.first?.desired?["title"].text { Text("Your edit: " + value) }
                if let value = conflict.remote?["title"].text { Text("Current task: " + value) }
                if conflict.operation == "patch", conflict.remote != nil {
                    Button("Keep my edit") { model.resolveItemConflict(keep: true) }
                }
                Button("Use current version") { model.resolveItemConflict(keep: false) }
            }
            if model.canUndo { Button("Undo", action: model.undoEdit) }
            let reminders = workspace.tasks.filter {
                $0.completedAt == nil && $0.reminderDismissed != true && ($0.reminder ?? .max) <= model.now.milliseconds
            }
            if view == "today", !reminders.isEmpty {
                Section("Reminders") {
                    ForEach(reminders) { task in
                        Button(task.title) { taskID = task.id }
                        Button("Dismiss reminder") { model.change(intent: .edit(.task, task.id)) { data in
                            guard let index = data.tasks.firstIndex(where: { $0.id == task.id }) else { return }
                            data.tasks[index].reminderDelivered = true
                            data.tasks[index].reminderDismissed = true
                        } }
                    }
                }
            }
            if view == "upcoming" {
                let tomorrow = model.dates.calendar.date(byAdding: .day, value: 1, to: model.now).map(model.dates.day) ?? model.today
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
                    DisclosureGroup("Completed (\(done.count))", isExpanded: $showCompleted) {
                        ForEach(done) { row($0) }
                    }
                }
            }
            if tasks.isEmpty { Text(view == "search" ? "Search titles, notes, and steps." : "No tasks here yet.").foregroundStyle(.secondary) }
        }
        .listStyle(.insetGrouped)
        .navigationTitle(list?.name ?? Builtin(rawValue: view)?.title ?? "Search")
        .toolbar {
            if view == "today" { Button("Suggestions") { showSuggestions = true } }
            Button("Data settings", systemImage: "gearshape") { showDataSettings = true }
            if model.accountService != nil {
                Menu("Account", systemImage: "person.crop.circle") {
                    if model.signedIn {
                        Button("Sync now") { model.scheduleSync() }
                        Button("Sign out") { showSignOut = true }
                    } else {
                        Button("Continue with Apple") { Task { await model.signIn("apple") } }
                        Button("Continue with Microsoft") { Task { await model.signIn("microsoft") } }
                    }
                }.disabled(model.accountBusy)
            }
            if let list {
                Menu("List options", systemImage: "ellipsis.circle") {
                    Picker("Sort tasks", selection: Binding(get: { list.sort }, set: { sort in
                        model.change(intent: .edit(.list, list.id)) { data in
                            if let index = data.lists.firstIndex(where: { $0.id == list.id }) { data.lists[index].sort = sort }
                        }
                    })) {
                        ForEach(ListSort.allCases) { Text($0.label).tag($0) }
                    }
                    Menu("Move to group") {
                        Button("No group") { group(list.id, in: "") }
                        ForEach(workspace.groups) { group in
                            Button(group.name) { self.group(list.id, in: group.id) }
                        }
                    }
                }
            }
        }
        .confirmationDialog("Sign out?", isPresented: $showSignOut) {
            Button("Sign out") { Task { await model.signOut() } }
            if model.hasPendingEdits {
                Button("Stay signed in and sync") { model.scheduleSync() }
                Button("Discard local edits and sign out", role: .destructive) { Task { await model.signOut(discardPending: true) } }
            }
        } message: {
            Text(model.hasPendingEdits
                 ? "Some edits are still waiting to sync. Edits the server already received may appear on other devices."
                 : "Saved edits stay on this device. Sign in again to continue syncing.")
        }
        .sheet(isPresented: $showDataSettings) { DataSettings(model: model) }
        .sheet(isPresented: $showSuggestions) {
            NavigationStack {
                List {
                    let proposed = suggestions(workspace)
                    if proposed.isEmpty { Text("No more suggestions.").foregroundStyle(.secondary) }
                    ForEach(proposed, id: \.0.id) { task, reason in
                        Button {
                            model.change(intent: .edit(.task, task.id)) { data in
                                if let index = data.tasks.firstIndex(where: { $0.id == task.id }) {
                                    data.tasks[index].selectedDate = model.today
                                }
                            }
                        } label: {
                            VStack(alignment: .leading) { Text(task.title); Text(reason).font(.caption) }
                        }
                    }
                }
                .navigationTitle("Suggestions")
                .toolbar { Button("Done") { showSuggestions = false } }
            }
        }
        .confirmationDialog("Reopen repeating task?", isPresented: Binding(
            get: { reopening != nil }, set: { if !$0 { reopening = nil } }
        ), presenting: reopening) { task in
            Button("Reopen task", role: .destructive) { model.change(intent: .completion(task.id, model.dates.calendar.timeZone), undoable: true) { try $0.reopen(task.id) } }
        } message: { task in
            Text("Remove the next occurrence of \(task.title) and reopen this task?")
        }
    }

    private func group(_ list: String, in group: String) {
        model.change(intent: .edit(.list, list)) { workspace in
            if let index = workspace.lists.firstIndex(where: { $0.id == list }) { workspace.lists[index].groupId = group }
        }
    }

    private func row(_ task: TaskRecord) -> some View {
        HStack(spacing: 8) {
            Button {
                if task.completedAt == nil {
                    model.change(intent: .completion(task.id, model.dates.calendar.timeZone), undoable: true) { $0.complete(task.id, now: model.now, dates: model.dates) }
                } else if task.successorId != nil { reopening = task }
                else { model.change(intent: .completion(task.id, model.dates.calendar.timeZone), undoable: true) { try $0.reopen(task.id) } }
            } label: {
                Image(systemName: task.completedAt == nil ? "square" : "checkmark.square.fill")
                    .frame(minWidth: 44, minHeight: 44)
            }
            .accessibilityLabel(task.completedAt == nil ? "Complete \(task.title)" : "Reopen \(task.title)")
            Button { taskID = task.id } label: {
                VStack(alignment: .leading) {
                    Text(task.title).foregroundStyle(.primary)
                    if !task.due.isEmpty { Text((task.due < model.today && task.completedAt == nil ? "Overdue · " : "Due ") + task.due)
                        .font(.caption).foregroundStyle(.secondary) }
                    if !task.steps.isEmpty { Text("\(task.steps.filter(\.done).count) of \(task.steps.count) steps")
                        .font(.caption).foregroundStyle(.secondary) }
                }.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            }
            Button {
                model.change(intent: .edit(.task, task.id)) { workspace in
                    if let index = workspace.tasks.firstIndex(where: { $0.id == task.id }) { workspace.tasks[index].priority.toggle() }
                }
            } label: {
                Image(systemName: task.priority ? "flag.fill" : "flag").frame(minWidth: 44, minHeight: 44)
            }
            .accessibilityLabel(task.priority ? "Clear priority for \(task.title)" : "Set priority for \(task.title)")
        }
        .buttonStyle(.borderless)
    }

    private func add(to view: String) {
        let value = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard hasText(value) else { return }
        var task = TaskRecord(title: value)
        if view == "today" { task.selectedDate = model.today }
        if view == "priority" { task.priority = true }
        if view == "upcoming" { task.due = model.dates.day(due) }
        if model.workspace?.lists.contains(where: { $0.id == view }) == true { task.listId = view }
        if model.change(intent: .edit(.task, task.id), { $0.tasks.append(task) }) { title = ""; captureFocused = true }
    }

    private func visibleTasks(_ workspace: Workspace, view: String, sort: ListSort) -> [TaskRecord] {
        switch view {
        case "today": return workspace.tasks.filter { $0.selectedDate == model.today }
        case "upcoming": return workspace.tasks.filter { $0.completedAt == nil && !$0.scheduledDay(model.dates).isEmpty }
            .sorted { $0.scheduledDay(model.dates) < $1.scheduledDay(model.dates) }
        case "priority": return workspace.tasks.filter { $0.priority && $0.completedAt == nil }
        case "completed": return workspace.tasks.filter { $0.completedAt != nil }.sorted { ($0.completedAt ?? 0) > ($1.completedAt ?? 0) }
        case "search":
            let term = searchKey(query)
            guard !term.isEmpty else { return [] }
            return workspace.tasks.filter { task in ([task.title, task.notes] + task.steps.map(\.title)).contains {
                searchKey($0).contains(term)
            } }
        default:
            let tasks = workspace.tasks.filter { $0.listId == view }
            switch sort {
            case .manual: return tasks
            case .date: return tasks.sorted { ($0.due.isEmpty ? "9999-99-99" : $0.due) < ($1.due.isEmpty ? "9999-99-99" : $1.due) }
            case .priority: return tasks.sorted { $0.priority && !$1.priority }
            case .title: return tasks.sorted { $0.title.localizedCompare($1.title) == .orderedAscending }
            }
        }
    }

    private func searchKey(_ value: String) -> String {
        value.split(whereSeparator: \.isWhitespace).joined(separator: " ").localizedLowercase
    }

    private func suggestions(_ workspace: Workspace) -> [(TaskRecord, String)] {
        let yesterday = model.dates.calendar.date(byAdding: .day, value: -1, to: model.now).map(model.dates.day) ?? ""
        let reasons: [(String, (TaskRecord) -> Bool)] = [
            ("From yesterday", { $0.selectedDate == yesterday }),
            ("Overdue", { !$0.due.isEmpty && $0.due < model.today }),
            ("Due today", { $0.due == model.today }),
            ("Priority", { $0.priority })
        ]
        var eligible = workspace.tasks.filter { $0.completedAt == nil && $0.selectedDate != model.today }
        return reasons.flatMap { reason, matches in
            let found = eligible.filter(matches)
            eligible.removeAll(where: matches)
            return found.map { ($0, reason) }
        }
    }
}
