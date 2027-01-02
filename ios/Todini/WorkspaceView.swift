import AuthenticationServices
import SwiftUI
import UserNotifications

struct WorkspaceView: View {
    let notifications: ReminderDelegate
    @AppStorage private var started: Bool
    @State private var navigation: WorkspaceNavigation
    @State private var model: WorkspaceModel

    init(notifications: ReminderDelegate, model: WorkspaceModel = WorkspaceModel(), selection: String = "today") {
        _started = AppStorage(wrappedValue: false, model.guestStartKey)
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
    private var preference: ListPreference?
    var selected: String? {
        didSet {
            // Returning to the sidebar or searching keeps the last list.
            guard let selected, selected != "search" else { return }
            preference?.save(selected)
        }
    }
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

    func restoreList(_ preference: ListPreference, workspace: Workspace?) {
        self.preference = nil
        selected = Builtin.today.id
        guard let workspace else { return }

        self.preference = preference
        guard let id = preference.read() else { return }

        let available = Builtin(rawValue: id) != nil || workspace.lists.contains { $0.id == id }
        selected = available ? id : Builtin.inbox.id
    }
}

struct SignInButton: View {
    let model: WorkspaceModel
    var title: LocalizedStringKey = "Sign in"
    var maxWidth: CGFloat?
    @State private var presented = false

    var body: some View {
        if !model.signedIn {
            Button(action: show) {
                Text(title).frame(maxWidth: maxWidth)
            }
            .disabled(model.accountBusy)
            .sheet(isPresented: $presented, content: chooser)
        }
    }

    func show() { presented = true }
    func cancel() { presented = false }

    func chooser() -> some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    SignInOptions(model: model)
                        .disabled(model.accountBusy)
                    if let issue = model.accountIssue { Text(issue).foregroundStyle(.secondary) }
                }
                .padding()
                .frame(maxWidth: .infinity)
            }
            // Keep Apple in view when a long error exceeds the sheet height.
            .defaultScrollAnchor(.center, for: .alignment)
            .scrollBounceBehavior(.basedOnSize)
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
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.authorizationController) private var authorizationController

    func signIn(_ provider: String) -> () -> Void {
        { Task { await model.signIn(provider, apple: authorizationController.performRequest) } }
    }

    @ViewBuilder var body: some View {
        if model.accountService == nil {
            Text("Sign-in is unavailable. Set TodiniAccountOrigin in the Xcode scheme to connect to a server.")
        } else if let options = model.options {
            if options.providers.isEmpty { Text("No sign-in methods are available.") }
            VStack(spacing: 12) {
                if options.providers.contains("apple") {
                    // UIKit sets the style at creation, so rebuild when appearance changes.
                    AppleSignInButton(style: colorScheme == .dark ? .white : .whiteOutline,
                                      action: signIn("apple"))
                        .id(colorScheme)
                        .frame(maxWidth: .infinity)
                        .frame(height: ProviderButton.height)
                }

                ForEach(options.providers, id: \.self) { name in
                    if name != "apple", let label = ProviderOptions.labels[name] {
                        ProviderButton(label: label, action: signIn(name))
                    }
                }
            }
            .frame(maxWidth: 360)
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
                    Label {
                        Text("Welcome to Todini")
                    } icon: {
                        Image("TodiniLogo").resizable().frame(width: 64, height: 64)
                    }
                } actions: {
                    VStack(spacing: 16) {
                        Button(action: useDevice) {
                            Text("Use on this device")
                                .foregroundStyle(Color(uiColor: .systemBackground))
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)

                        SignInButton(model: model, title: "Sign-in for cross-device syncing", maxWidth: .infinity)
                            .buttonStyle(.bordered)

                        Text("Signing in lets you access your lists from the app and the web!\nLearn more at [https://todini.app](https://todini.app)")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .controlSize(.large)
                    .buttonBorderShape(.capsule)
                    .padding(.top, 12)
                    .frame(maxWidth: 360)
                }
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
        .onChange(of: model.workspace != nil, initial: true, workspaceChanged)
        .onChange(of: notifications.destination, openReminderIfReady)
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
        workspaceChanged()
    }

    private func workspaceChanged() {
        navigation.restoreList(model.listPreference, workspace: model.workspace)
        openReminderIfReady()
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

    func keepEdit() { model.resolveItemConflict(choice: .device) }
    func takeCurrent() {
        let target = model.itemConflict?.changes.first
        model.resolveItemConflict(choice: .server)
        if let target, target.kind == .list, navigation.selected == target.id,
           model.workspace?.lists.contains(where: { $0.id == target.id }) == false {
            navigation.selected = Builtin.inbox.id
        }
    }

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

                        let canAdd = hasText(navigation.title)
                        Button(action: add(to: view)) {
                            Label("Add task", systemImage: "plus")
                                .foregroundStyle(Color(uiColor: canAdd ? .systemBackground : .secondaryLabel))
                        }
                        .labelStyle(.iconOnly)
                        .buttonStyle(.borderedProminent)
                        .buttonBorderShape(.circle)
                        .controlSize(.large)
                        .disabled(!canAdd)
                    }
                    if view == "upcoming" { DatePicker("Due date", selection: $navigation.due, displayedComponents: .date) }
                    ForEach(workspace.matchingTasks(tasks, title: navigation.title), content: taskMatch)
                }
            }
            if let error = model.error { Text(error).foregroundStyle(.red) }
            if let issue = model.accountIssue { Text(issue).foregroundStyle(.secondary) }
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
                    .multilineTextAlignment(.leading)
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
                    Text(task.title)
                        .multilineTextAlignment(.leading)
                        .foregroundStyle(.primary)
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
