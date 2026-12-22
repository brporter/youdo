import SwiftUI

@Observable
final class TaskDraft {
    let baseline: TaskRecord
    var task: TaskRecord
    var stepTitle = ""
    var confirmRemoval = false

    init(_ task: TaskRecord) {
        self.baseline = task
        self.task = task
    }

    func addStep() {
        task.steps.append(TaskStep(title: stepTitle.trimmingCharacters(in: .whitespacesAndNewlines)))
        stepTitle = ""
    }

    func deleteSteps(at offsets: IndexSet) {
        task.steps.remove(atOffsets: offsets)
    }

    func requestRemoval() { confirmRemoval = true }
}

struct TaskEditor: View {
    @Environment(\.dismiss) private var dismiss
    @State private var draft: TaskDraft
    let lists: [TaskList]
    let today: String
    let model: WorkspaceModel

    init(task: TaskRecord, lists: [TaskList], today: String, model: WorkspaceModel) {
        self.lists = lists
        self.today = today
        self.model = model
        _draft = State(initialValue: TaskDraft(task))
    }

    var body: TaskEditorForm {
        TaskEditorForm(draft: draft, lists: lists, today: today, model: model,
                       refresh: model.refreshReminders, close: dismiss.callAsFunction)
    }
}

struct TaskEditorForm: View {
    @Bindable var draft: TaskDraft
    let lists: [TaskList]
    let today: String
    let model: WorkspaceModel
    let refresh: (WorkspaceModel.Permission) -> Void
    let close: () -> Void

    var selectedToday: Binding<Bool> {
        Binding(get: { draft.task.selectedDate == today }, set: { draft.task.selectedDate = $0 ? today : "" })
    }

    var hasDueDate: Binding<Bool> {
        Binding(get: { !draft.task.due.isEmpty }, set: {
            draft.task.due = $0 ? today : ""
            if !$0 { draft.task.recurrence = .none }
        })
    }

    var dueDate: Binding<Date> {
        Binding(get: { model.dates.parse(draft.task.due) ?? Date() }, set: {
            draft.task.due = model.dates.day($0)
            draft.task.anchorDay = nil
        })
    }

    var hasReminder: Binding<Bool> {
        Binding(get: { draft.task.reminder != nil }, set: {
            let hour: TimeInterval = 3600
            draft.task.reminder = $0 ? Date().addingTimeInterval(hour).milliseconds : nil
        })
    }

    func reminderDate(_ reminder: Int64) -> Binding<Date> {
        Binding(get: { Date(milliseconds: reminder) }, set: { draft.task.reminder = $0.milliseconds })
    }

    var body: some View {
        Form {
            Section("Task") {
                TextField("Task title", text: $draft.task.title)
                Toggle("Priority", isOn: $draft.task.priority)
                Toggle("Show in Today", isOn: selectedToday)
                Picker("List", selection: $draft.task.listId) {
                    Text("Inbox").tag("inbox")
                    listOptions
                }
                TextField("Notes", text: $draft.task.notes, axis: .vertical)
            }
            Section("Steps") {
                ForEach($draft.task.steps, content: stepRow).onDelete(perform: deleteSteps)
                TextField("New step", text: $draft.stepTitle)
                Button("Add step", action: addStep).disabled(!hasText(draft.stepTitle))
            }
            Section("Schedule") {
                Toggle("Due date", isOn: hasDueDate)
                if hasDueDate.wrappedValue {
                    DatePicker("Due", selection: dueDate, displayedComponents: .date)
                    Picker("Repeat", selection: $draft.task.recurrence) {
                        repeatOptions
                    }
                }
                Toggle("Reminder", isOn: hasReminder)
                if let reminder = draft.task.reminder {
                    DatePicker("Remind me", selection: reminderDate(reminder))
                }
            }
            if let error = model.error { Text(error).foregroundStyle(.red) }
            Button("Delete task", role: .destructive, action: requestRemoval)
        }
        .navigationTitle("Task details")
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button("Save changes", action: save).disabled(!hasText(draft.task.title))
                SignInButton(model: model)
            }
        }
        .confirmationDialog("Delete \(draft.baseline.title)?", isPresented: $draft.confirmRemoval) {
            Button("Delete task", role: .destructive, action: remove)
        }
    }

    var listOptions: ForEach<[TaskList], String, some View> {
        ForEach(lists) { list in Text(list.name).tag(list.id) }
    }

    var repeatOptions: ForEach<[Recurrence], String, some View> {
        ForEach(Recurrence.allCases) { recurrence in Text(recurrence.label).tag(recurrence) }
    }

    var stepRow: (Binding<TaskStep>) -> Toggle<TextField<Text>> {
        { step in Toggle(isOn: step.done) { TextField("Step", text: step.title) } }
    }

    var addStep: () -> Void { draft.addStep }
    var deleteSteps: (IndexSet) -> Void { draft.deleteSteps }
    var requestRemoval: () -> Void { draft.requestRemoval }

    var remove: () -> Void {
        {
            let id = draft.baseline.id
            if model.change(intent: .edit(.task, id), history: .record, { $0.tasks.removeAll { $0.id == id } }) { close() }
        }
    }

    var save: () -> Void {
        {
            let baseline = draft.baseline
            let updatedReminder = draft.task.reminder != baseline.reminder
            guard model.change(intent: .edit(.task, baseline.id), { workspace in
                try workspace.saveDraft(draft.task, baseline: baseline)
            }) else { return }

            if updatedReminder && draft.task.reminder != nil { refresh(.request) }
            close()
        }
    }
}
