import CryptoKit
import Foundation

actor SyncCoordinator {
    let transport: SyncTransport
    let store: AccountSyncStore
    private var legacy: AccountCache?
    private var running = false
    private static let preconditionFailed = 412
    private static let conflictLimit = 2
    private static let expirationLimit = 2
    private static let expirationDelay: TimeInterval = 60
    private static let headConflict = "structural_conflict"

    init(transport: SyncTransport, store: AccountSyncStore, legacy: AccountCache?) {
        self.transport = transport
        self.store = store
        self.legacy = legacy
    }

    func syncProjection() async throws -> (SyncReplica, Workspace?) {
        let current = try await sync()
        return (current, current.baseline == nil ? nil : try current.workspace())
    }

    func sync() async throws -> SyncReplica {
        guard !running else { return try store.load() }
        running = true
        defer { running = false }
        try await pull()
        for _ in 0..<16 {
            try Task.checkCancellation()
            let replica = try store.load()
            guard var action = replica.nextUpload else { return replica }
            guard let baseline = replica.baseline else { throw WorkspaceError.changed }
            if action.frozen == nil {
                let children = SyncActions.bundleTasks(&action, replica: replica)
                action.frozen = try SyncActions.freeze(&action, replica: replica)
                action.generation = baseline.generation
                if action.frozen == nil {
                    if action.problem == nil { try store.remove(action.sequence) }
                    else { try store.update(action) }
                    continue
                }
                try store.update(action, absorbing: children)
            }
            do {
                let receipt = try await send(&action)
                try Task.checkCancellation()
                guard receipt.mutationId == action.id else { throw AccountError.invalidResponse }
                action.receipt = receipt
                try store.update(action)
                try await pull()
            } catch let error as SyncHTTPError where shouldRestart(action, error) {
                try await pull()
                try Task.checkCancellation()
                let latest = try store.load()
                guard let saved = latest.actions.first(where: { $0.id == action.id }), saved.problem == nil else { continue }
                restart(&action, after: error, latest: latest)
                try store.update(action)
            } catch let error as SyncHTTPError where error.code == "generation_changed" {
                try await pull(snapshot: true)
            } catch let error as SyncHTTPError where [400, 404, 409, 410, Self.preconditionFailed, 413, 422, 428].contains(error.status)
                && error.code != "page_expired" {
                try await pull()
                try Task.checkCancellation()
                action.problem = error.code ?? "edit_rejected"
                try store.update(action)
            } catch {
                try Task.checkCancellation()
                if (error as? SyncHTTPError)?.status == 401 { throw error }
                action.retries += 1
                let delay = min(60, pow(2, Double(min(action.retries - 1, 6)))) * Double.random(in: 0.8...1.2)
                action.retryDate = Date().addingTimeInterval(max(delay, (error as? SyncHTTPError)?.retryAfter ?? 0))
                try store.update(action)
                throw error
            }
        }
        return try store.load()
    }

    static func canRetryBundle(_ action: SyncAction) -> Bool {
        action.operation == SyncActions.listBundle && action.problem == headConflict
    }

    private func restart(_ action: inout SyncAction, after error: SyncHTTPError, latest: SyncReplica) {
        if action.operation != SyncActions.listBundle {
            action.retries += 1
        } else if error.code == Self.headConflict {
            // A newer head cannot resolve a different record with the same ID.
            let records = Dictionary(uniqueKeysWithValues: latest.nodes.map { ($0.key, $0) })
            if action.changes.contains(where: { edit in
                guard let record = records[edit.key] else { return false }
                return record.value != edit.desired
            }) {
                action.problem = "already_exists"
                return
            }
            let retries = action.headRetries ?? 0
            guard retries < Self.conflictLimit else {
                action.problem = Self.headConflict
                return
            }
            action.headRetries = retries + 1
        } else {
            action.expirationRetries = (action.expirationRetries ?? 0) + 1
            if action.expirationRetries == Self.expirationLimit {
                action.retryDate = Date().addingTimeInterval(Self.expirationDelay)
                action.expirationRetries = nil
            }
        }

        action.id = UUID()
        action.frozen = nil
    }

    private func shouldRestart(_ action: SyncAction, _ error: SyncHTTPError) -> Bool {
        if action.operation == SyncActions.listBundle {
            // Expired parts need fresh keys without spending a head retry.
            if error.code == "upload_expired" { return true }
            return error.code == Self.headConflict
        }

        return error.status == Self.preconditionFailed && action.retries < Self.conflictLimit
            && ["patch", "completeRecurring", "reopenRecurring"].contains(action.operation)
    }

    private func pull(snapshot forced: Bool = false) async throws {
        let replica = try store.load()
        let baseline = replica.baseline
        let snapshot = forced || baseline == nil
        var previous: SyncPage?
        do {
            while true {
                let data: Data
                if let token = previous?.nextPage { data = try await transport.request(["pages", token]) }
                else if let baseline, !snapshot {
                    data = try await transport.request(["changes"], query: [URLQueryItem(name: "cursor", value: baseline.cursor)])
                } else { data = try await transport.request(["snapshot"]) }
                try Task.checkCancellation()
                let page = try JSONDecoder().decode(SyncPage.self, from: data)
                try page.checked(after: previous, share: transport.share, snapshot: snapshot)
                if !snapshot && page.generation != baseline?.generation {
                    try await pull(snapshot: true)
                    return
                }
                if previous == nil {
                    if page.cursor == baseline?.cursor, page.nextPage == nil, page.changes.isEmpty, page.metadata.isEmpty,
                       replica.actions.allSatisfy({ $0.receipt == nil }) { return }
                    try store.startTraversal()
                }
                try store.stage(page.pageIndex, data: data)
                previous = page
                if page.cursor != nil {
                    let legacy = baseline == nil ? self.legacy : nil
                    try store.install(page) { replica in
                        if let legacy { return try SyncActions.migrate(legacy, replica: replica) }
                        return []
                    }
                    self.legacy = nil
                    return
                }
            }
        } catch let error as SyncHTTPError where !snapshot && ["cursor_expired", "generation_changed"].contains(error.code) {
            try await pull(snapshot: true)
        }
    }

    private func send(_ action: inout SyncAction) async throws -> SyncReceipt {
        guard let request = action.frozen, let generation = action.generation else { throw WorkspaceError.changed }
        let data: Data
        if var upload = request.upload, let source = request.body {
            struct UploadResponse: Decodable { let uploadId: UUID }
            struct Part: Encodable { let index: Int; let bytes: Int; let sha256: String }
            struct Manifest: Encodable {
                let operation: String
                let transferId: UUID
                let expectedHead: SyncVersion
                let bytes: Int
                let parts: [Part]
                let counts: [String: Int]
            }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
            if let id = upload.uploadId {
                let response = try await transport.request(["uploads", id.uuidString.lowercased(), "commit"],
                    method: "POST", body: Data("{}".utf8), key: action.id, generation: generation)
                return try JSONDecoder().decode(SyncReceipt.self, from: response)
            }
            let partSize = 1_048_576
            let chunks = upload.parts.indices.map { index in
                source.subdata(in: index * partSize..<min((index + 1) * partSize, source.count))
            }
            let parts = chunks.enumerated().map { index, chunk in
                Part(index: index, bytes: chunk.count,
                     sha256: SHA256.hash(data: chunk).map { String(format: "%02x", $0) }.joined())
            }
            var counts = [String: Int]()
            for changed in action.changes { counts[changed.kind.collection, default: 0] += 1 }
            for kind in SyncKind.allCases where counts[kind.collection] == nil { counts[kind.collection] = 0 }
            let manifest = Manifest(operation: upload.operation, transferId: action.id, expectedHead: upload.expectedHead,
                                    bytes: source.count, parts: parts, counts: counts)
            let started = try await transport.request(["uploads"], method: "POST", body: encoder.encode(manifest),
                                                      key: upload.start, generation: generation)
            let id = try JSONDecoder().decode(UploadResponse.self, from: started).uploadId
            let name = id.uuidString.lowercased()
            for (index, bytes) in chunks.enumerated() {
                try Task.checkCancellation()
                _ = try await transport.request(["uploads", name, "parts", String(index)], method: "PUT", body: bytes,
                                                type: "application/octet-stream", key: upload.parts[index], generation: generation)
            }
            try Task.checkCancellation()
            upload.uploadId = id
            action.frozen?.upload = upload
            try store.update(action)
            data = try await transport.request(["uploads", name, "commit"], method: "POST", body: Data("{}".utf8),
                                               key: action.id, generation: generation)
        } else {
            data = try await transport.request(request.segments, method: request.method, body: request.body,
                                               key: action.id, generation: generation, version: request.version, create: request.create)
        }
        return try JSONDecoder().decode(SyncReceipt.self, from: data)
    }
}
