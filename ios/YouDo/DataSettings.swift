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

struct DataSettings: View {
    @Environment(\.dismiss) private var dismiss
    @State private var exportFile: WorkspaceFile?
    @State private var exportName = ""
    @State private var exporting = false
    @State private var confirmReadable = false
    @State private var importing = false
    @State private var imported: Workspace?
    @State private var importedRaw: SyncValue?
    @State private var message: String?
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
                if let imported {
                    Section("Review import") {
                        Text("\(imported.tasks.count) tasks and \(imported.lists.count) lists")
                        Button("Import tasks") {
                            if model.importWorkspace(imported, raw: importedRaw) {
                                self.imported = nil
                                importedRaw = nil
                                message = "Workspace imported."
                            }
                        }
                        Button("Cancel import", role: .cancel) {
                            self.imported = nil
                            importedRaw = nil
                        }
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
                if let message { Text(message).foregroundStyle(.secondary) }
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
                    message = "Device tasks added. The original device-only workspace is still available."
                    self.deviceCopy = nil
                }
            }
        } message: {
            Text("Tasks and lists will be added to your account. Conflicting records are kept as copies.")
        }
        .confirmationDialog("Export workspace?", isPresented: $confirmReadable) {
            Button("Export workspace") {
                makeFile("youdo-workspace") {
                    try model.exportWorkspace()
                }
            }
        } message: { Text("Anyone with this file can read the tasks it contains.") }
        .fileExporter(isPresented: $exporting, document: exportFile, contentType: .json, defaultFilename: exportName) {
            if case .failure = $0 { message = "Couldn’t export your backup. Try again." }
            exportFile = nil
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.json]) { result in
            do {
                let url = try result.get()
                let scoped = url.startAccessingSecurityScopedResource()
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                let data = try FileHandle(forReadingFrom: url)
                defer { try? data.close() }
                let limit = model.usesItemSync ? 64 * 1024 * 1024 : 2_100_000
                let bytes = try data.read(upToCount: limit + 1) ?? Data()
                guard bytes.count <= limit else { throw WorkspaceError.invalid }
                let workspace = try JSONDecoder().decode(Workspace.self, from: bytes).validated()
                importedRaw = model.usesItemSync ? try JSONDecoder().decode(SyncValue.self, from: bytes) : nil
                imported = workspace
                message = nil
            } catch { message = "Choose a valid YouDo backup." }
        }
    }

    private func makeFile(_ name: String, body: () throws -> Data) {
        do {
            exportFile = try WorkspaceFile(data: body())
            exportName = name
            exporting = true
            message = nil
        } catch { message = "Couldn’t create the backup. Try again." }
    }
}
