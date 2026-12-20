import SwiftUI
import UniformTypeIdentifiers

struct WorkspaceFile: Transferable {
    static let readableContentTypes: [UTType] = [.json]
    let data: Data

    static var transferRepresentation: some TransferRepresentation {
        DataRepresentation(exportedContentType: .json) { $0.data }
    }
}

struct WorkspaceBackup {
    var exportFile: WorkspaceFile?
    var exporting = false
    var imported: Workspace?
    var importedRaw: SyncValue?
    var message: String?

    mutating func prepareExport(_ encode: () throws -> Data) {
        do {
            exportFile = try WorkspaceFile(data: encode())
            exporting = true
            message = nil
        } catch { message = "Couldn’t create the backup. Try again." }
    }

    mutating func finishExport(_ result: Result<URL, Error>) {
        if case .failure = result { message = "Couldn’t export your backup. Try again." }
        exportFile = nil
        exporting = false
    }

    mutating func read(_ result: Result<URL, Error>, itemSync: Bool) {
        do {
            let url = try result.get()
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            let data = try FileHandle(forReadingFrom: url)
            defer { try? data.close() }
            let limit = itemSync ? 64 * 1024 * 1024 : 2_100_000
            let bytes = try data.read(upToCount: limit + 1) ?? Data()
            guard bytes.count <= limit else { throw WorkspaceError.invalid }
            let workspace = try JSONDecoder().decode(Workspace.self, from: bytes).validated()
            importedRaw = itemSync ? try JSONDecoder().decode(SyncValue.self, from: bytes) : nil
            imported = workspace
            message = nil
        } catch { message = "Choose a valid YouDo backup." }
    }

    mutating func cancelImport() {
        imported = nil
        importedRaw = nil
    }

    @MainActor
    mutating func acceptImport(into model: WorkspaceModel) {
        guard let imported, model.importWorkspace(imported, raw: importedRaw) else { return }
        cancelImport()
        message = "Workspace imported."
    }
}

@Observable
final class DataSettingsState {
    var backup = WorkspaceBackup()
    var confirmReadable = false
    var importing = false
    var deviceCopy: Workspace?
    var reviewDeviceTasks = false
    var confirmDeletion = false
}

struct DataSettings: View {
    @Environment(\.dismiss) private var dismiss
    @State private var state = DataSettingsState()
    let model: WorkspaceModel

    var body: DataSettingsForm {
        DataSettingsForm(state: state, model: model, close: dismiss.callAsFunction)
    }
}

struct DataSettingsForm: View {
    @Bindable var state: DataSettingsState
    let model: WorkspaceModel
    let close: () -> Void
    var deviceAccount = "guest"

    var body: some View {
        NavigationStack {
            Form {
                if model.signedIn, let deviceCopy = state.deviceCopy,
                   !deviceCopy.tasks.isEmpty || !deviceCopy.lists.isEmpty || !deviceCopy.groups.isEmpty {
                    Section("Device-only tasks") {
                        Text("\(deviceCopy.tasks.count) tasks and \(deviceCopy.lists.count) lists")
                        Button("Add device tasks to account", action: reviewDeviceTasks)
                    }
                }
                Section("Backups") {
                    Button("Export workspace", action: requestExport)
                    Button("Import workspace", action: requestImport)
                }
                if let imported = state.backup.imported {
                    Section("Review import") {
                        Text("\(imported.tasks.count) tasks and \(imported.lists.count) lists")
                        Button("Import tasks", action: acceptImport)
                        Button("Cancel import", role: .cancel, action: cancelImport)
                    }
                }
                if let credential = model.credential, !model.hasDeletionRequest {
                    SignInSettings(model: model, credential: credential)
                }
                if model.signedIn || model.hasDeletionRequest {
                    Section("Account") {
                        if model.hasDeletionRequest {
                            Button("Check deletion status", action: checkStatus)
                            Button("Continue account deletion", role: .destructive, action: continueDeletion)
                        } else {
                            Button("Delete account", role: .destructive, action: requestDeletion)
                        }
                    }.disabled(model.accountBusy)
                }
                if let outcome = model.deletionMessage { Text(outcome) }
                if let message = state.backup.message { Text(message).foregroundStyle(.secondary) }
                if let error = model.error { Text(error).foregroundStyle(.red) }
            }
            .navigationTitle("Data settings")
            .toolbar { Button("Done", action: close) }
        }
        .task(loadDeviceTasks)
        .confirmationDialog("Permanently delete account?", isPresented: $state.confirmDeletion) {
            Button("Confirm identity and delete", role: .destructive, action: deleteAccount)
        } message: {
            Text("YouDo will delete your account, its synced tasks and lists, and pending edits on this device. Other devices will lose account access. Backups and exported copies may remain. Export a backup first if you want to keep your tasks.")
        }
        .confirmationDialog("Add device tasks?", isPresented: $state.reviewDeviceTasks) {
            Button("Add tasks", action: addDeviceTasks)
        } message: {
            Text("Tasks and lists will be added to your account. Conflicting records are kept as copies.")
        }
        .confirmationDialog("Export workspace?", isPresented: $state.confirmReadable) {
            Button("Export workspace", action: export)
        } message: { Text("Anyone with this file can read the tasks it contains.") }
        .fileExporter(isPresented: $state.backup.exporting, item: state.backup.exportFile, contentTypes: WorkspaceFile.readableContentTypes,
                      defaultFilename: "youdo-workspace", onCompletion: finishExport, onCancellation: cancelExport)
        .fileImporter(isPresented: $state.importing, allowedContentTypes: WorkspaceFile.readableContentTypes, onCompletion: read)
    }

    var loadDeviceTasks: @MainActor @Sendable () async -> Void {
        {
            guard model.signedIn else { return }
            state.deviceCopy = try? GuestStore.open(account: deviceAccount).load()
        }
    }

    var reviewDeviceTasks: () -> Void { { state.reviewDeviceTasks = true } }
    var addDeviceTasks: () -> Void {
        {
            guard let deviceCopy = state.deviceCopy, model.addDeviceTasks(deviceCopy) else { return }
            state.backup.message = "Device tasks added. The original device-only workspace is still available."
            state.deviceCopy = nil
        }
    }

    var requestExport: () -> Void { { state.confirmReadable = true } }
    var export: () -> Void { { state.backup.prepareExport { try model.exportWorkspace() } } }
    var finishExport: (Result<URL, Error>) -> Void { { state.backup.finishExport($0) } }
    var cancelExport: () -> Void {
        {
            state.backup.exportFile = nil
            state.backup.exporting = false
        }
    }

    var requestImport: () -> Void { { state.importing = true } }
    var read: (Result<URL, Error>) -> Void { { state.backup.read($0, itemSync: model.usesItemSync) } }
    var acceptImport: () -> Void { { state.backup.acceptImport(into: model) } }
    var cancelImport: () -> Void { { state.backup.cancelImport() } }

    var requestDeletion: () -> Void { { state.confirmDeletion = true } }
    var checkStatus: () -> Void { { Task { await model.checkDeletion() } } }
    var continueDeletion: () -> Void { { Task { await model.checkDeletion(reauthenticate: true) } } }
    var deleteAccount: () -> Void { { Task { await model.deleteAccount() } } }
}
