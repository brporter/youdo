import SwiftUI
import XCTest
@testable import YouDo

final class WorkspaceModelTests: XCTestCase {
    @MainActor
    func testClosedWorkspaceAndInvalidOrigins() async {
        let model = WorkspaceModel()
        XCTAssertNil(model.workspace)
        XCTAssertThrowsError(try model.exportWorkspace())
        XCTAssertFalse(model.importWorkspace(Workspace()))
        XCTAssertFalse(model.hasPendingEdits)
        XCTAssertNil(model.itemConflict)
        XCTAssertFalse(model.canUndo)
        XCTAssertFalse(model.usesItemSync)
        XCTAssertFalse(model.loadingAccount)
        XCTAssertFalse(model.signedIn)
        XCTAssertEqual(model.reminderScope, "guest")
        model.undoEdit()
        model.resolveConflict(useRemote: true)
        model.resolveItemConflict(keep: true)
        model.scheduleSync()
        let defaults = UserDefaults.standard
        let key = "YouDoAccountOrigin"
        let previous = defaults.object(forKey: key)
        defer { defaults.set(previous, forKey: key) }
        defaults.removeObject(forKey: key)
        model.configureAccount()
        XCTAssertNil(model.accountService)

        for origin in ["http://example.org", "https://example.org/a/b", "https://name@example.org",
                       "https://example.org/?secret", "https://example.org/#route"] {
            defaults.set(origin, forKey: key)
            model.configureAccount()
            XCTAssertNil(model.accountService)
        }
        await model.signIn("unused")
        await model.deleteAccount()
        await model.checkDeletion()
        XCTAssertFalse(model.accountBusy)
    }

    @MainActor
    func testGuestImportConflictUndoAndReload() throws {
        let defaults = UserDefaults.standard
        let key = "YouDoUITestStore"
        let previous = defaults.object(forKey: key)
        let id = UUID().uuidString
        defaults.set(id, forKey: key)
        defer {
            defaults.set(previous, forKey: key)
            try? GuestStore.deleteAccount("ui-test-" + id)
        }
        let model = WorkspaceModel()
        model.configureAccount()
        model.open()
        XCTAssertNil(model.error)
        XCTAssertEqual(model.workspace, Workspace())
        let initial = Workspace(tasks: [TaskRecord(id: "id", title: "Tea")])
        XCTAssertTrue(model.importWorkspace(initial))
        let imported = try JSONDecoder().decode(Workspace.self, from: model.exportWorkspace())
        XCTAssertEqual(imported, initial)
        XCTAssertTrue(model.canUndo)
        model.undoEdit()
        XCTAssertEqual(model.workspace, Workspace())
        XCTAssertFalse(model.canUndo)
        XCTAssertTrue(model.addDeviceTasks(initial))
        var conflict = initial
        conflict.tasks[0].title = "Coffee"
        XCTAssertFalse(model.importWorkspace(conflict))
        XCTAssertNotNil(model.error)
        XCTAssertFalse(model.change { _ in throw WorkspaceError.storage })
        XCTAssertNotNil(model.error)
        let reopened = WorkspaceModel()
        reopened.open()
        XCTAssertEqual(reopened.workspace, initial)
        XCTAssertNil(reopened.error)
    }

    @MainActor
    func testBackupAndTaskFormsRenderForAGuest() throws {
        let model = WorkspaceModel()
        let task = TaskRecord(title: "Tea", due: "2026-12-12", recurrence: .weekly,
                              steps: [TaskStep(title: "Buy")])
        let list = TaskList(name: "Home")
        model.workspace = Workspace(tasks: [task], lists: [list])
        model.hasDeletionRequest = true
        model.deletionMessage = "Pending"
        model.error = "Offline"
        let file = WorkspaceFile(data: try model.exportWorkspace())
        XCTAssertEqual(WorkspaceFile.readableContentTypes, [.json])
        XCTAssertEqual(try JSONDecoder().decode(Workspace.self, from: file.data), model.workspace)
        let editor = TaskEditor(task: task, lists: [list], today: model.today, model: model)
        let size = CGSize(width: 390, height: 844)
        let settings = UIHostingController(rootView: DataSettings(model: model))
        let form = UIHostingController(rootView: NavigationStack { editor })
        XCTAssertGreaterThan(settings.sizeThatFits(in: size).height, 0)
        XCTAssertGreaterThan(form.sizeThatFits(in: size).height, 0)
        XCTAssertEqual(model.workspace?.tasks.first, task)
    }
}

extension WorkspaceModelTests {
    @MainActor
    private func withAccount(_ exercise: (WorkspaceModel, GuestStore) throws -> Void) throws {
        let origin = try XCTUnwrap(URL(string: "https://\(UUID().uuidString).invalid/test"))
        let credential = NativeCredential(token: "test", account: .init(id: "1", provider: "test"))
        let defaults = UserDefaults.standard
        let key = "YouDoAccountOrigin"
        let previous = defaults.object(forKey: key)
        defaults.set(origin.absoluteString, forKey: key)
        defer {
            defaults.set(previous, forKey: key)
            try? CredentialStore.clear(origin: origin)
        }
        try CredentialStore.save(credential, origin: origin)
        let model = WorkspaceModel()
        model.configureAccount()
        XCTAssertTrue(model.signedIn)
        let account = model.reminderScope
        guard account != "guest" else { return XCTFail("Expected account-specific storage") }
        defer { try? GuestStore.deleteAccount(account) }
        // A pending conflict keeps the coordinator offline throughout these edits.
        model.conflict = AccountCache(revision: 1, base: Workspace(), workspace: Workspace())
        try exercise(model, GuestStore.open(account: account))
    }

    @MainActor
    func testCachedAccountEdits() async throws {
        try withAccount { model, store in
            let local = Workspace(tasks: [TaskRecord(title: "Local")])
            let cache = AccountCache(revision: 1, base: Workspace(), workspace: local)
            try store.saveValue(cache)
            model.resolveConflict(useRemote: true)
            XCTAssertNotNil(model.accountIssue)
            model.open()
            XCTAssertNil(model.accountIssue)
            XCTAssertEqual(model.workspace, local)
            XCTAssertTrue(model.change { $0.tasks[0].title = "Edited" })
            XCTAssertEqual(try store.loadValue(AccountCache.self)?.workspace.tasks.first?.title, "Edited")
            XCTAssertFalse(model.change { _ in throw WorkspaceError.changed })
            XCTAssertTrue(model.error?.contains("changed") == true)
            XCTAssertFalse(model.hasPendingEdits)
        }
    }

    @MainActor
    func testLegacyPendingProjection() async throws {
        try withAccount { model, store in
            let original = Workspace(tasks: [TaskRecord(id: "t", title: "Tea")],
                                     lists: [TaskList(id: "l", name: "Home")],
                                     groups: [ListGroup(id: "g", name: "Group")])
            try store.saveValue(AccountCache(revision: 5, base: original, workspace: original))
            let items = AccountSyncStore(backing: store)
            try items.initialize()
            var next = original
            next.tasks[0].title = "Coffee"
            let patch = try XCTUnwrap(SyncActions.prepare(.edit(.task, "t"), before: original,
                                                           after: next, replica: items.load()))
            _ = try items.enqueue(patch)
            model.open()
            XCTAssertNil(model.error)
            XCTAssertTrue(model.hasPendingEdits)
            XCTAssertEqual(model.workspace, next)
            XCTAssertEqual(try JSONDecoder().decode(Workspace.self, from: model.exportWorkspace()), next)
        }
    }

    @MainActor
    func testUndoAfterAcknowledgement() async throws {
        try withAccount { model, store in
            let task = TaskRecord(id: "t", title: "Tea", due: model.today, recurrence: .daily)
            let local = Workspace(tasks: [task], lists: [TaskList(id: "l", name: "Home")],
                                  groups: [ListGroup(id: "g", name: "Group")])
            let items = AccountSyncStore(backing: store)
            try items.initialize()
            var rows = try SyncKind.allCases.flatMap { kind in
                try local.syncIDs(kind).map { id in
                    SyncRow(kind: kind, id: id, version: SyncVersion(1), deleted: false,
                            position: "1", value: try local.syncRecord(kind, id: id))
                }
            }
            rows.append(SyncRow(kind: .task, id: "previous", version: SyncVersion(1),
                                deleted: true, position: nil, value: nil))
            let payload: SyncValue = .object([
                "mode": .string("snapshot"), "scope": .object(["type": .string("personal")]),
                "readId": .string(UUID().uuidString), "generation": .string(UUID().uuidString),
                "through": .string("1"), "cursor": .string("cursor"), "nextPage": .null,
                "pageIndex": .integer(0), "changes": try SyncValue.encode(rows), "metadata": .array([])
            ])
            let data = try JSONEncoder().encode(payload)
            try items.stage(0, data: data)
            try items.install(JSONDecoder().decode(SyncPage.self, from: data))
            model.open()
            XCTAssertEqual(model.workspace, local)
            let edits: [(SyncIntent, (inout Workspace) -> Void, String)] = [
                (.edit(.list, "l"), { $0.lists[0].name = "Work" }, "patch"),
                (.edit(.group, "g"), { $0.groups[0].name = "New" }, "patch"),
                (.completion("t", model.dates.calendar.timeZone), {
                    $0.complete("t", now: model.now, dates: model.dates)
                }, "reopenRecurring"),
                (.edit(.task, "t"), { $0.tasks.removeAll() }, "restoreSelection")
            ]
            for (intent, change, inverse) in edits {
                XCTAssertTrue(model.change(intent: intent, undoable: true, change))
                let pending = try XCTUnwrap(items.load().actions.first)
                try items.remove(pending.sequence)
                model.undoEdit()
                XCTAssertNil(model.error)
                XCTAssertEqual(model.workspace, local)
                XCTAssertEqual(try items.load().actions.first?.operation, inverse)
                try items.discardPending()
            }
        }
    }

    @MainActor
    func testItemEditUndoAndConflicts() async throws {
        try withAccount { model, store in
            let task = TaskRecord(id: "tea", title: "Tea")
            let local = Workspace(tasks: [task])
            let items = AccountSyncStore(backing: store)
            try items.initialize()
            let row = SyncRow(kind: .task, id: task.id, version: SyncVersion(1), deleted: false,
                              position: "1", value: try local.syncRecord(.task, id: task.id))
            let payload: SyncValue = .object([
                "mode": .string("snapshot"), "scope": .object(["type": .string("personal")]),
                "readId": .string(UUID().uuidString), "generation": .string(UUID().uuidString),
                "through": .string("1"), "cursor": .string("cursor"), "nextPage": .null,
                "pageIndex": .integer(0), "changes": try SyncValue.encode([row]), "metadata": .array([])
            ])
            let data = try JSONEncoder().encode(payload)
            try items.stage(0, data: data)
            try items.install(JSONDecoder().decode(SyncPage.self, from: data))
            model.open()
            XCTAssertTrue(model.usesItemSync)
            XCTAssertEqual(model.workspace, local)
            XCTAssertFalse(model.change { $0.tasks.removeAll() })
            XCTAssertTrue(model.change(intent: .edit(.task, task.id), undoable: true) { $0.tasks[0].title = "New" })
            XCTAssertTrue(model.hasPendingEdits)
            XCTAssertTrue(model.canUndo)
            let queued = try XCTUnwrap(items.load().actions.first)
            let later = try items.enqueue(SyncAction(operation: "patch", changes: queued.changes))
            model.undoEdit()
            XCTAssertNotNil(model.error)
            XCTAssertEqual(try items.load().actions.count, 2)
            try items.remove(later.sequence)
            model.undoEdit()
            XCTAssertEqual(model.workspace, local)
            XCTAssertFalse(model.hasPendingEdits)
            XCTAssertFalse(model.canUndo)
            XCTAssertFalse(try model.exportWorkspace().isEmpty)

            // Simulate an acknowledgement received before the user taps Undo.
            XCTAssertTrue(model.change(intent: .edit(.task, task.id), undoable: true) { $0.tasks[0].title = "Juice" })
            let pending = try XCTUnwrap(items.load().actions.first)
            try items.remove(pending.sequence)
            model.undoEdit()
            XCTAssertEqual(model.workspace, local)
            XCTAssertEqual(try items.load().actions.first?.operation, "patch")
            try items.discardPending()

            var conflicting = pending
            conflicting.remote = row.value
            conflicting.problem = "changed"
            conflicting.retries = 2
            try items.update(conflicting)
            for keep in [true, false] {
                let reopened = WorkspaceModel()
                reopened.configureAccount()
                reopened.conflict = model.conflict
                reopened.open()
                XCTAssertEqual(reopened.itemConflict?.id, pending.id)
                let view = WorkspaceContent(model: reopened, notifications: ReminderDelegate(),
                                            navigation: WorkspaceNavigation(selection: "today"), started: .constant(true))
                _ = view.conflictReview
                if keep { view.keepEdit() } else { view.takeCurrent() }
                XCTAssertNil(reopened.itemConflict)
                if keep {
                    let retry = try XCTUnwrap(items.load().actions.first)
                    XCTAssertNotEqual(retry.id, pending.id)
                    XCTAssertEqual(retry.retries, 0)
                    XCTAssertEqual(reopened.workspace?.tasks.first?.title, "Juice")
                    try items.update(conflicting)
                } else {
                    XCTAssertEqual(reopened.workspace, local)
                    XCTAssertFalse(reopened.hasPendingEdits)
                }
            }
        }
    }
}

extension WorkspaceModelTests {
    @MainActor
    func testGuestWorkspaceLayout() throws {
        let model = WorkspaceModel()
        let list = TaskList(name: "Home", groupId: "home")
        let active = TaskRecord(title: "Call", listId: list.id, due: model.today,
                                selectedDate: model.today, priority: true, notes: "Before dinner")
        let done = TaskRecord(title: "Read", selectedDate: model.today, completedAt: 1)
        let data = Workspace(tasks: [active, done], lists: [list], groups: [ListGroup(id: "home", name: "Family")])
        model.workspace = try data.validated()
        model.undo = Workspace()
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(true, forKey: "guestWorkspaceEnabled")
        for width in [390.0, 1024.0] {
            let view = WorkspaceView(notifications: ReminderDelegate(), model: model)
                .defaultAppStorage(defaults)
                .environment(\.horizontalSizeClass, width < 400 ? .compact : .regular)
            let host = UIHostingController(rootView: view)
            let size = CGSize(width: width, height: 844)
            host.view.frame = CGRect(origin: .zero, size: size)
            host.view.layoutIfNeeded()
            XCTAssertGreaterThan(host.sizeThatFits(in: size).height, 0)
            XCTAssertEqual(model.workspace, data)
            XCTAssertTrue(model.canUndo)
        }
    }
}
