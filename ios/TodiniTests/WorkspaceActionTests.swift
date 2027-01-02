import SwiftUI
import XCTest
@testable import Todini

@MainActor
final class WorkspaceActionTests: XCTestCase {
    private func withGuest(_ test: (WorkspaceModel) throws -> Void) throws {
        let defaults = UserDefaults.standard
        let key = "TodiniUITestStore"
        let previous = defaults.object(forKey: key)
        let id = UUID().uuidString
        defaults.set(id, forKey: key)
        defer {
            defaults.set(previous, forKey: key)
            try? WorkspaceDatabase.deleteAccount("ui-test-" + id)
        }
        let model = WorkspaceModel()
        model.configureAccount()
        model.open()
        try test(model)
        XCTAssertNil(model.error)
    }

    func testOrganizeLists() throws {
        try withGuest { model in
            model.createGroup(" ")
            XCTAssertTrue(try XCTUnwrap(model.workspace).groups.isEmpty)
            model.createGroup(" Home ")
            let group = try XCTUnwrap(model.workspace?.groups.first)
            XCTAssertEqual(group.name, "Home")
            XCTAssertNil(model.createList("\n"))
            let first = try XCTUnwrap(model.createList(" Groceries "))
            let second = try XCTUnwrap(model.createList("School"))
            model.renameList(first, to: "  ")
            let original = try XCTUnwrap(model.workspace?.lists.first)
            XCTAssertEqual(original.name, "Groceries")
            model.moveList(original, direction: 1)
            XCTAssertEqual(model.workspace?.lists.map(\.id), [second, first])
            model.renameList(first, to: " Shopping\n")
            model.sortList(first, by: .priority)
            model.group(first, in: group.id)
            let updated = try XCTUnwrap(model.workspace?.lists.last)
            XCTAssertEqual(updated.name, "Shopping")
            XCTAssertEqual(updated.sort, .priority)
            XCTAssertEqual(updated.groupId, group.id)
            model.ungroup(group.id)
            XCTAssertEqual(model.workspace?.lists.last?.groupId, "")
            XCTAssertEqual(model.workspace?.groups, [])
        }
    }

    func testRemoveAndRestoreLists() throws {
        try withGuest { model in
            let id = try XCTUnwrap(model.createList("Home"))
            XCTAssertTrue(model.addTask(" Call ", to: id, due: model.now))
            let original = try XCTUnwrap(model.workspace)
            XCTAssertEqual(original.tasks.first?.title, "Call")
            XCTAssertTrue(model.removeList(id, moveTo: "inbox"))
            XCTAssertEqual(model.workspace?.tasks.first?.listId, "inbox")
            model.undoEdit()
            XCTAssertEqual(model.workspace, original)
            XCTAssertTrue(model.removeList(id, moveTo: nil))
            XCTAssertEqual(model.workspace?.tasks, [])
            model.undoEdit()
            XCTAssertEqual(model.workspace, original)
        }
    }

    func testTaskActionsPersist() throws {
        try withGuest { model in
            XCTAssertFalse(model.addTask(" ", to: "today", due: model.now))
            XCTAssertTrue(model.addTask("Read", to: "upcoming", due: model.now))
            let id = try XCTUnwrap(model.workspace?.tasks.first?.id)
            model.togglePriority(id)
            model.selectToday(id)
            model.dismissReminder(id)
            model.open()
            let task = try XCTUnwrap(model.workspace?.tasks.first)
            XCTAssertEqual(task.due, model.today)
            XCTAssertEqual(task.selectedDate, model.today)
            XCTAssertTrue(task.priority)
            XCTAssertTrue(task.reminderDelivered)
            XCTAssertEqual(task.reminderDismissed, true)
            model.complete(id)
            XCTAssertEqual(model.workspace?.tasks.first?.completedAt, model.now.milliseconds)
            model.reopen(id)
            XCTAssertEqual(model.workspace?.tasks.first, task)
        }
    }

    func testStaleActions() throws {
        let closed = WorkspaceModel()
        XCTAssertNil(closed.createList("Home"))
        XCTAssertFalse(closed.addTask("Read", to: "today", due: closed.now))
        try withGuest { model in
            let before = model.workspace
            model.renameList("removed", to: "Work")
            model.togglePriority("removed")
            XCTAssertEqual(model.workspace, before)
        }
    }
}

extension WorkspaceActionTests {
    func testListMenuSelection() throws {
        try withGuest { model in
            @Bindable var prompts = ListPrompts()
            let selection = Selection()
            let selected = Binding<String?>(get: { selection.id }, set: { selection.id = $0 })
            let menu = ListMenu(model: model, workspace: try XCTUnwrap(model.workspace),
                                selected: selected, prompts: prompts)
            menu.begin(.group)()
            prompts.name = "Work"
            menu.create()
            XCTAssertEqual(model.workspace?.groups.first?.name, "Work")
            XCTAssertNil(selection.id)
            menu.begin(.list)()
            XCTAssertTrue(prompts.name.isEmpty)
            prompts.name = "New"
            menu.create()
            let list = try XCTUnwrap(model.workspace?.lists.first)
            XCTAssertEqual(selection.id, list.id)
            let creating = $prompts.creating.isPresented()
            XCTAssertTrue(creating.wrappedValue)
            creating.wrappedValue = false
            XCTAssertNil(prompts.creating)
            menu.rename(list)()
            XCTAssertEqual(prompts.name, "New")
            _ = menu.renameActions(list)
            prompts.name = "Updated"
            menu.saveName(list)()
            XCTAssertEqual(model.workspace?.lists.first?.name, "Updated")
            $prompts.renaming.isPresented().wrappedValue = false
            XCTAssertNil(prompts.renaming)
        }
    }

    func testListRemovalPrompts() throws {
        try withGuest { model in
            let id = try XCTUnwrap(model.createList("Home"))
            let target = try XCTUnwrap(model.createList("Work"))
            let workspace = try XCTUnwrap(model.workspace)
            let list = try XCTUnwrap(workspace.lists.first)
            @Bindable var prompts = ListPrompts()
            let selection = Selection()
            selection.id = id
            let selected = Binding<String?>(get: { selection.id }, set: { selection.id = $0 })
            let menu = ListMenu(model: model, workspace: workspace, selected: selected, prompts: prompts)
            XCTAssertEqual(menu.destinations(for: list).map(\.id), [target])
            _ = menu.listActions(list)
            menu.move(list, direction: 1)()
            XCTAssertEqual(model.workspace?.lists.first?.id, target)
            menu.move(list, direction: -1)()
            menu.requestRemoval(list)()
            _ = menu.removalActions(list)
            _ = menu.destinationButtons(list).content(workspace.lists[1])
            _ = menu.removalMessage(list)
            menu.confirmDeletion(list)()
            $prompts.removing.isPresented().wrappedValue = false
            XCTAssertEqual(prompts.deletingContents, list)
            XCTAssertEqual(model.workspace, workspace)
            _ = menu.deleteActions(list)
            _ = menu.deleteMessage(list)
            menu.remove(list, to: nil)()
            XCTAssertEqual(selection.id, "inbox")
            model.undoEdit()
            selection.id = id
            menu.remove(list, to: target)()
            XCTAssertEqual(selection.id, target)
            XCTAssertEqual(model.workspace?.lists.map(\.id), [target])
        }
    }

    @MainActor private final class Selection {
        var id: String?
    }
}

extension WorkspaceActionTests {
    func testReopenMatchingTask() throws {
        try withGuest { model in
            let list = try XCTUnwrap(model.createList("Groceries"))
            for title in ["Buy oat milk", "Oat milk powder", "Oat milk", "Bread"] {
                XCTAssertTrue(model.addTask(title, to: list, due: model.now))
            }
            XCTAssertTrue(model.addTask("Oat milk", to: "inbox", due: model.now))
            let milk = try XCTUnwrap(model.workspace?.tasks.first { $0.listId == list && $0.title == "Oat milk" })
            model.complete(milk.id)

            let navigation = WorkspaceNavigation(selection: list)
            navigation.title = "  OAT   miLk "
            let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                        navigation: navigation, started: .constant(true))
            let workspace = try XCTUnwrap(model.workspace)
            let tasks = workspace.visibleTasks(view: list, sort: .manual, query: "", today: model.today, dates: model.dates)
            XCTAssertTrue(workspace.matchingTasks(tasks, title: " \n").isEmpty)
            let matches = workspace.matchingTasks(tasks, title: navigation.title)
            XCTAssertEqual(matches.map(\.title), ["Oat milk", "Oat milk powder", "Buy oat milk"])

            // Size the split view so the list renders both active and completed matches.
            for width in [390.0, 1024.0] {
                let layout = view.environment(\.horizontalSizeClass, width < 400 ? .compact : .regular)
                let host = UIHostingController(rootView: layout)
                let size = CGSize(width: width, height: 844)
                host.view.frame = CGRect(origin: .zero, size: size)
                host.view.layoutIfNeeded()
                XCTAssertGreaterThan(host.sizeThatFits(in: size).height, 0)
            }

            XCTAssertFalse(navigation.showCompleted)
            view.toggleCompletion(try XCTUnwrap(matches.first))()
            XCTAssertEqual(model.workspace?.tasks.first { $0.id == milk.id }, milk)
            XCTAssertEqual(model.workspace?.tasks.count, workspace.tasks.count)
        }
    }

    func testGuestPreferences() throws {
        try withGuest { first in
            let key = first.guestStartKey
            let list = first.listPreference
            defer { list.clear() }
            list.save("upcoming")
            try withGuest { second in
                XCTAssertNotEqual(second.guestStartKey, key)
                XCTAssertNil(second.listPreference.read())
            }
            XCTAssertEqual(first.listPreference.read(), "upcoming")
        }
    }

    func testRestoreList() {
        let first = ListPreference(scope: UUID().uuidString)
        let second = ListPreference(scope: UUID().uuidString)
        defer {
            first.clear()
            second.clear()
        }
        let list = TaskList(name: "Home")
        let workspace = Workspace(lists: [list])
        let navigation = WorkspaceNavigation(selection: "today")
        navigation.restoreList(first, workspace: workspace)
        navigation.selected = list.id
        navigation.selected = nil
        navigation.selected = "search"
        navigation.restoreList(first, workspace: nil)
        XCTAssertEqual(navigation.selected, "today")
        navigation.restoreList(second, workspace: workspace)
        XCTAssertEqual(navigation.selected, "today")
        navigation.selected = "priority"

        navigation.restoreList(first, workspace: workspace)
        XCTAssertEqual(navigation.selected, list.id)
        navigation.restoreList(second, workspace: workspace)
        XCTAssertEqual(navigation.selected, "priority")
        navigation.restoreList(first, workspace: Workspace())
        XCTAssertEqual(navigation.selected, "inbox")
    }

    func testWorkspaceNavigation() throws {
        try withGuest { model in
            let notifications = ReminderDelegate()
            let navigation = WorkspaceNavigation(selection: "inbox")
            let view = WorkspaceContent(model: model, notifications: notifications,
                                        navigation: navigation, started: .constant(true))
            navigation.title = "Walk"
            view.add(to: "inbox")()
            XCTAssertTrue(navigation.title.isEmpty)
            let task = try XCTUnwrap(model.workspace?.tasks.first)
            notifications.destination = task.id
            notifications.destinationScope = model.reminderScope
            view.openReminderIfReady()
            XCTAssertEqual(navigation.taskID, task.id)
            XCTAssertEqual(navigation.selected, task.listId)
            _ = view.destination(task.id)
            _ = view.destination("deleted")
            view.accountChanged()
            XCTAssertEqual(navigation.selected, "today")
            XCTAssertNil(navigation.taskID)
            view.openReminderIfReady()
            XCTAssertNil(navigation.taskID)

            view.openTask(task)()
            XCTAssertEqual(navigation.taskID, task.id)
            view.dismissReminder(task)()
            XCTAssertEqual(model.workspace?.tasks.first?.reminderDismissed, true)
            view.togglePriority(task)()
            XCTAssertTrue(try XCTUnwrap(model.workspace?.tasks.first).priority)
            view.selectSuggestion(task)()
            XCTAssertEqual(model.workspace?.tasks.first?.selectedDate, model.today)
            view.toggleCompletion(task)()
            let completed = try XCTUnwrap(model.workspace?.tasks.first)
            XCTAssertNotNil(completed.completedAt)
            var repeating = completed
            repeating.successorId = "next"
            view.toggleCompletion(repeating)()
            XCTAssertEqual(navigation.reopening, repeating)
            _ = view.reopenAction(repeating)
            _ = view.reopenMessage(repeating)
            XCTAssertEqual(model.workspace?.tasks.first, completed)
            view.reopen(completed)()
            XCTAssertNil(model.workspace?.tasks.first?.completedAt)
            view.toggleCompletion(task)()
            view.toggleCompletion(completed)()
            XCTAssertNil(model.workspace?.tasks.first?.completedAt)
        }
    }

    func testGroupAndSortActions() throws {
        try withGuest { model in
            model.createGroup("Home")
            let group = try XCTUnwrap(model.workspace?.groups.first)
            let id = try XCTUnwrap(model.createList("Shopping"))
            model.group(id, in: group.id)
            let workspace = try XCTUnwrap(model.workspace)
            let list = try XCTUnwrap(workspace.lists.first)
            let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                        navigation: WorkspaceNavigation(selection: id), started: .constant(true))
            _ = view.listOptions(list, workspace: workspace)
            _ = view.groupOptions(list, groups: workspace.groups).content(group)
            let order = view.sortOrder(list)
            XCTAssertEqual(order.wrappedValue, list.sort)
            order.wrappedValue = .title
            XCTAssertEqual(model.workspace?.lists.first?.sort, .title)
            let menu = ListMenu(model: model, workspace: workspace, selected: .constant(id), prompts: ListPrompts())
            let rows = menu.groupedLists(group)
            XCTAssertEqual(rows.data, [list])
            _ = rows.content(list)
            view.move(list, to: "")()
            XCTAssertEqual(model.workspace?.lists.first?.groupId, "")
            view.move(list, to: group.id)()
            XCTAssertEqual(model.workspace?.lists.first?.groupId, group.id)
            menu.ungroup(group)()
            XCTAssertEqual(model.workspace?.lists.first?.groupId, "")
        }
    }

    func testReviewAndSuggestions() throws {
        let model = WorkspaceModel()
        let task = TaskRecord(title: "Old", priority: true)
        let workspace = Workspace(tasks: [task])
        model.workspace = workspace
        let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                    navigation: WorkspaceNavigation(selection: "today"), started: .constant(true))
        let edit = try SyncEdit(kind: .task, id: task.id, original: nil, desired: SyncValue.encode(task))
        var conflict = SyncAction(operation: "patch", changes: [edit])
        conflict.remote = try SyncValue.encode(TaskRecord(id: task.id, title: "New"))
        _ = view.reviewConflict(conflict)
        _ = view.reviewConflict(SyncAction(operation: "create", changes: []))
        _ = view.suggestion((task, "Priority"))
        for data in [workspace, Workspace()] {
            model.workspace = data
            let host = UIHostingController(rootView: view.suggestions())
            let size = CGSize(width: 390, height: 844)
            host.view.frame = CGRect(origin: .zero, size: size)
            host.view.layoutIfNeeded()
            XCTAssertGreaterThan(host.sizeThatFits(in: size).height, 0)
            XCTAssertEqual(model.workspace, data)
        }
    }
}

extension WorkspaceActionTests {
    func testGuestMenuActions() async throws {
        try withGuest { model in
            let navigation = WorkspaceNavigation(selection: "today")
            let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                        navigation: navigation, started: .constant(false))
            view.useDevice()
            XCTAssertNotNil(model.workspace)
            view.showSuggestions()
            XCTAssertTrue(navigation.showSuggestions)
            view.hideSuggestions()
            XCTAssertFalse(navigation.showSuggestions)
            view.showSettings()
            XCTAssertTrue(navigation.showDataSettings)
            XCTAssertTrue(view.settings().model === model)
            let form = view.settings().body
            form.confirmSignOut()
            XCTAssertTrue(form.state.showSignOut)
        }

        let guest = WorkspaceModel()
        let view = WorkspaceContent(model: guest, notifications: ReminderDelegate(),
                                    navigation: WorkspaceNavigation(selection: "today"), started: .constant(false))
        let button = SignInButton(model: guest)
        button.show()
        _ = button.chooser()
        button.cancel()
        SignInOptions(model: guest).signIn("apple")()
        view.signOut()
        view.settings().body.discardAndSignOut()
        view.settings().body.signOut()
        await Task.yield()
        XCTAssertFalse(guest.signedIn)
        XCTAssertFalse(guest.accountBusy)
        XCTAssertNil(guest.workspace)
    }
}

extension WorkspaceActionTests {
    func testTaskTitleAlignment() throws {
        let view = WorkspaceContent(model: WorkspaceModel(), notifications: ReminderDelegate(),
                                    navigation: WorkspaceNavigation(selection: "today"), started: .constant(true))

        let fullLine = "MMMMMMMM"

        // Compare the first letter while changing the length of the second line.
        func leadingEdge(_ secondLine: String) throws -> Data {
            let task = TaskRecord(title: fullLine + "\n" + secondLine)
            let row = view.completedRows([task]).content(task)
                .frame(width: 320)
                .multilineTextAlignment(.center)

            let image = try XCTUnwrap(ImageRenderer(content: row).cgImage)
            let titleStart = 44 + 8 // Completion button and spacing
            let strip = CGRect(x: titleStart, y: 0, width: 14, height: image.height)
            return try XCTUnwrap(image.cropping(to: strip).flatMap { UIImage(cgImage: $0).pngData() })
        }

        XCTAssertEqual(try leadingEdge("M"), try leadingEdge(fullLine))
        XCTAssertNotEqual(try leadingEdge("M"), try leadingEdge("I"))
    }

    func testWorkspaceFallbacks() {
        let model = WorkspaceModel()
        let navigation = WorkspaceNavigation(selection: "search")
        let view = WorkspaceContent(model: model, notifications: ReminderDelegate(),
                                    navigation: navigation, started: .constant(true))
        XCTAssertEqual(view.openFailure, "Open your workspace to see your tasks.")
        XCTAssertTrue(view.proposedTasks.isEmpty)
        navigation.selected = nil
        XCTAssertEqual(view.selectedView, "today")
        XCTAssertEqual(view.dayOrToday(nil), model.today)
        XCTAssertEqual(view.dayOrToday(model.now), model.today)
        let completed = TaskRecord(title: "Read", completedAt: 1)
        let rows = view.completedRows([completed])
        XCTAssertEqual(rows.data, [completed])
        _ = rows.content(completed)
        for option in ListSort.allCases { _ = view.sortOptions.content(option) }
    }

    func testCancelListPrompts() {
        let list = TaskList(name: "School")
        let prompts = ListPrompts()
        prompts.begin(.group)
        prompts.cancelCreation()
        XCTAssertNil(prompts.creating)
        prompts.rename(list)
        prompts.cancelRename()
        XCTAssertNil(prompts.renaming)
        prompts.deletingContents = list
        prompts.cancelDeletion()
        XCTAssertNil(prompts.deletingContents)
    }
}
