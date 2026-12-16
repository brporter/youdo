import SwiftUI
import UniformTypeIdentifiers

struct WorkspaceFile: FileDocument {
    static let readableContentTypes: [UTType] = [.json]
    let data: Data

    init(data: Data) { self.data = data }
    init(configuration: ReadConfiguration) throws {
        guard let data = configuration.file.regularFileContents else { throw WorkspaceError.invalid }
        self.data = data
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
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

struct DataSettings: View {
    @Environment(\.dismiss) private var dismiss
    @State private var backup = WorkspaceBackup()
    @State private var confirmReadable = false
    @State private var importing = false
    @State private var deviceCopy: Workspace?
    @State private var reviewDeviceTasks = false
    @State private var confirmDeletion = false
    let model: WorkspaceModel

    var body: some View {
        NavigationStack {
            Form {
                if model.signedIn, let deviceCopy,
                   !deviceCopy.tasks.isEmpty || !deviceCopy.lists.isEmpty || !deviceCopy.groups.isEmpty {
                    Section("Device-only tasks") {
                        Text("\(deviceCopy.tasks.count) tasks and \(deviceCopy.lists.count) lists")
                        Button("Add device tasks to account") { reviewDeviceTasks = true }
                    }
                }
                Section("Backups") {
                    Button("Export workspace") { confirmReadable = true }
                    Button("Import workspace") { importing = true }
                }
                if let imported = backup.imported {
                    Section("Review import") {
                        Text("\(imported.tasks.count) tasks and \(imported.lists.count) lists")
                        Button("Import tasks") {
                            backup.acceptImport(into: model)
                        }
                        Button("Cancel import", role: .cancel) { backup.cancelImport() }
                    }
                }
                if model.signedIn || model.hasDeletionRequest {
                    Section("Account") {
                        if model.hasDeletionRequest {
                            Button("Check deletion status") { Task { await model.checkDeletion() } }
                            Button("Continue account deletion", role: .destructive) {
                                Task { await model.checkDeletion(reauthenticate: true) }
                            }
                        } else {
                            Button("Delete account", role: .destructive) { confirmDeletion = true }
                        }
                    }.disabled(model.accountBusy)
                }
                if let outcome = model.deletionMessage { Text(outcome) }
                if let message = backup.message { Text(message).foregroundStyle(.secondary) }
                if let error = model.error { Text(error).foregroundStyle(.red) }
            }
            .navigationTitle("Data settings")
            .toolbar { Button("Done") { dismiss() } }
        }
        .task {
            if model.signedIn { deviceCopy = try? GuestStore.open().load() }
        }
        .confirmationDialog("Permanently delete account?", isPresented: $confirmDeletion) {
            Button("Confirm identity and delete", role: .destructive) { Task { await model.deleteAccount() } }
        } message: {
            Text("YouDo will delete your account, its synced tasks and lists, and pending edits on this device. Other devices will lose account access. Backups and exported copies may remain. Export a backup first if you want to keep your tasks.")
        }
        .confirmationDialog("Add device tasks?", isPresented: $reviewDeviceTasks) {
            Button("Add tasks") {
                if let deviceCopy, model.addDeviceTasks(deviceCopy) {
                    backup.message = "Device tasks added. The original device-only workspace is still available."
                    self.deviceCopy = nil
                }
            }
        } message: {
            Text("Tasks and lists will be added to your account. Conflicting records are kept as copies.")
        }
        .confirmationDialog("Export workspace?", isPresented: $confirmReadable) {
            Button("Export workspace") {
                backup.prepareExport { try model.exportWorkspace() }
            }
        } message: { Text("Anyone with this file can read the tasks it contains.") }
        .fileExporter(isPresented: $backup.exporting, document: backup.exportFile, contentType: .json,
                      defaultFilename: "youdo-workspace") { backup.finishExport($0) }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.json]) {
            backup.read($0, itemSync: model.usesItemSync)
        }
    }
}
