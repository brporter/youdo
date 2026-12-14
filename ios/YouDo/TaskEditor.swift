import SwiftUI

struct TaskEditor: View {
    @Environment(\.dismiss) private var dismiss
    @State private var baseline: TaskRecord
    @State private var draft: TaskRecord
    @State private var stepTitle = ""
    @State private var confirmRemoval = false
    let task: TaskRecord
    let lists: [TaskList]
    let today: String
    let model: WorkspaceModel

    init(task: TaskRecord, lists: [TaskList], today: String, model: WorkspaceModel) {
        self.task = task
        self.lists = lists
        self.today = today
        self.model = model
        _baseline = State(initialValue: task)
        _draft = State(initialValue: task)
    }

    var body: some View {
        Form {
            Section("Task") {
                TextField("Task title", text: $draft.title)
                Toggle("Priority", isOn: $draft.priority)
                Toggle("Show in Today", isOn: Binding(get: { draft.selectedDate == today }, set: { draft.selectedDate = $0 ? today : "" }))
                Picker("List", selection: $draft.listId) {
                    Text("Inbox").tag("inbox")
                    ForEach(lists) { Text($0.name).tag($0.id) }
                }
                TextField("Notes", text: $draft.notes, axis: .vertical)
            }
            Section("Steps") {
                ForEach($draft.steps) { $step in
                    Toggle(isOn: $step.done) { TextField("Step", text: $step.title) }
                }.onDelete { draft.steps.remove(atOffsets: $0) }
                TextField("New step", text: $stepTitle)
                Button("Add step") {
                    draft.steps.append(TaskStep(title: stepTitle.trimmingCharacters(in: .whitespacesAndNewlines)))
                    stepTitle = ""
                }.disabled(!hasText(stepTitle))
            }
            Section("Schedule") {
                Toggle("Due date", isOn: Binding(get: { !draft.due.isEmpty }, set: {
                    draft.due = $0 ? today : ""
                    if !$0 { draft.recurrence = .none }
                }))
                if !draft.due.isEmpty {
                    DatePicker("Due", selection: Binding(get: { model.dates.parse(draft.due) ?? Date() }, set: {
                        draft.due = model.dates.day($0)
                        draft.anchorDay = nil
                    }), displayedComponents: .date)
                    Picker("Repeat", selection: $draft.recurrence) {
                        ForEach(Recurrence.allCases) { Text($0.label).tag($0) }
                    }
                }
                Toggle("Reminder", isOn: Binding(get: { draft.reminder != nil }, set: {
                    draft.reminder = $0 ? Date().addingTimeInterval(3600).milliseconds : nil
                }))
                if let reminder = draft.reminder {
                    DatePicker("Remind me", selection: Binding(get: { Date(milliseconds: reminder) }, set: {
                        draft.reminder = $0.milliseconds
                    }))
                }
            }
            if let error = model.error { Text(error).foregroundStyle(.red) }
            Button("Delete task", role: .destructive) { confirmRemoval = true }
        }
        .navigationTitle("Task details")
        .toolbar { Button("Save changes", action: save).disabled(!hasText(draft.title)) }
        .confirmationDialog("Delete \(task.title)?", isPresented: $confirmRemoval) {
            Button("Delete task", role: .destructive) {
                if model.change(intent: .edit(.task, task.id), undoable: true, { $0.tasks.removeAll { $0.id == task.id } }) { dismiss() }
            }
        }
    }

    private func save() {
        draft.title = draft.title.trimmingCharacters(in: .whitespacesAndNewlines)
        let updatedReminder = draft.reminder != baseline.reminder
        if updatedReminder { draft.reminderDelivered = false; draft.reminderDismissed = nil }
        if model.change(intent: .edit(.task, task.id), { workspace in
            guard let index = workspace.tasks.firstIndex(where: { $0.id == task.id }) else { throw WorkspaceError.changed }
            workspace.tasks[index] = try SyncActions.mergeDraft(baseline, desired: draft, remote: workspace.tasks[index])
        }) {
            if updatedReminder && draft.reminder != nil { model.refreshReminders(requestPermission: true) }
            dismiss()
        }
    }
}
