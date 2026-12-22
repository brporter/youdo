import CryptoKit
import Foundation
import SQLite3

struct SyncBaseline: Codable, Sendable {
    let generation: UUID
    let cursor: String
    let through: SyncVersion
}

struct SyncEdit: Codable, Sendable {
    let kind: SyncKind
    let id: String
    let original: SyncValue?
    let desired: SyncValue?
    var afterId: String? = nil
    var key: String { kind.rawValue + "/" + id }

    fileprivate func redirectingList(_ list: String) -> SyncEdit {
        func redirected(_ value: SyncValue?) -> SyncValue? {
            guard kind == .task, let value, value["listId"].text == list else { return value }
            var fields = value.fields
            fields["listId"] = .string(Builtin.inbox.id)
            return .object(fields)
        }

        return SyncEdit(kind: kind, id: id, original: redirected(original), desired: redirected(desired), afterId: afterId)
    }
}

struct SyncAction: Codable, Sendable {
    var id = UUID()
    var sequence: Int64 = 0
    var generation: UUID?
    var operation: String
    var changes: [SyncEdit]
    var fields: [String: SyncValue] = [:]
    var capacity: SyncVersion? = nil
    var frozen: FrozenSyncRequest?
    var receipt: SyncReceipt?
    var problem: String?
    var remote: SyncValue?
    var retries = 0
    var networkAttempts: Int?
    var headRetries: Int?
    var expirationRetries: Int?
    var retryDate: Date?

    fileprivate var listAnchor: String? {
        guard operation == "moveBefore", changes.first?.kind == .list else { return nil }
        return fields["beforeId"]?.text
    }
}

struct SyncReplica: Sendable {
    var baseline: SyncBaseline?
    var nodes: [SyncRow]
    var metadata: [SyncValue]
    var actions: [SyncAction]
    var tombstones: [SyncRow] = []

    // Delayed retries and receipts still need a future sync.
    var needsUpload: Bool {
        firstUnblocked { _ in true } != nil
    }

    var nextUpload: SyncAction? {
        firstUnblocked { action in
            action.receipt == nil && action.retryDate.map { $0 <= Date() } != false
        }
    }

    private func firstUnblocked(_ eligible: (SyncAction) -> Bool) -> SyncAction? {
        var blocked = Set<String>()
        var pendingLists = Set<String>()
        return actions.first { action in
            // Both move destinations and reorder anchors must exist on the server.
            let waiting = action.listAnchor.map(pendingLists.contains) == true ||
                action.fields["destinationId"]?.text.map(pendingLists.contains) == true ||
                action.changes.contains { edit in
                    guard edit.kind == .task, let list = edit.desired?["listId"].text else { return false }
                    return pendingLists.contains(list)
                }
            if !waiting, action.problem == nil,
               blocked.isDisjoint(with: action.changes.map(\.key)),
               eligible(action) { return true }

            for edit in action.changes {
                blocked.insert(edit.key)
                if edit.kind == .list, edit.original == nil, edit.desired != nil {
                    pendingLists.insert(edit.id)
                }
            }
            return false
        }
    }

    func metadataVersion(_ key: String) -> SyncVersion {
        let value = metadata.first { AccountSyncStore.metadataKey($0) == key }?["version"].text
        return SyncVersion(value.flatMap(Int64.init) ?? 0)
    }

    func document() -> [String: [SyncValue]] {
        let sorted = nodes.sorted { a, b in
            let left = a.position.flatMap(Int64.init) ?? 0
            let right = b.position.flatMap(Int64.init) ?? 0
            return left == right ? a.id < b.id : left < right
        }
        var records = Dictionary(grouping: sorted, by: { $0.kind.collection }).mapValues { $0.compactMap(\.value) }
        func items(for kind: SyncKind) -> [SyncValue] { records[kind.collection] ?? [] }
        for action in actions {
            // Append imports in one pass while keeping confirmed rows on replay.
            if action.changes.allSatisfy({ $0.original == nil && $0.desired != nil && $0.afterId == nil }) {
                for (kind, edits) in Dictionary(grouping: action.changes, by: { $0.kind }) {
                    var known = Set(items(for: kind).compactMap { $0["id"].text })
                    for edit in edits where known.insert(edit.id).inserted {
                        if let value = edit.desired { records[kind.collection, default: []].append(value) }
                    }
                }
                continue
            }

            for edit in action.changes {
                var items = items(for: edit.kind)
                let index = items.firstIndex { $0["id"].text == edit.id }
                if let desired = edit.desired {
                    if let index, let original = edit.original {
                        var fields = items[index].fields
                        for (key, value) in desired.fields where original[key] != value { fields[key] = value }
                        for key in original.fields.keys where desired.fields[key] == nil { fields.removeValue(forKey: key) }
                        items[index] = .object(fields)
                    } else if index == nil {
                        let anchor = edit.afterId.flatMap { id in items.firstIndex { $0["id"].text == id } }
                        items.insert(desired, at: anchor.map { $0 + 1 } ?? items.count)
                    }
                } else if let index { items.remove(at: index) }
                records[edit.kind.collection] = items
            }
            if action.operation == "moveBefore", let edit = action.changes.first {
                let ids = action.fields["order"]?.items.compactMap(\.text) ?? []
                var items = items(for: edit.kind)
                let selected = Set(ids)
                let slots = items.indices.filter { index in items[index]["id"].text.map(selected.contains) == true }
                let recordsByID = Dictionary(uniqueKeysWithValues: slots.compactMap { index in
                    items[index]["id"].text.map { ($0, items[index]) }
                })
                for (index, record) in zip(slots, ids.compactMap({ recordsByID[$0] })) { items[index] = record }
                records[edit.kind.collection] = items
            }
        }
        for kind in SyncKind.allCases where records[kind.collection] == nil { records[kind.collection] = [] }
        return records
    }

    func workspace() throws -> Workspace {
        try JSONDecoder().decode(Workspace.self, from: JSONEncoder().encode(document())).validated()
    }
}

struct AccountSyncStore: Sendable {
    let backing: WorkspaceDatabase
    var scope = "personal"

    private enum Table: Int32 { case baseline, nodes, metadata, actions, staging, tombstones = 6 }
    private static let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

    func initialize() throws {
        try backing.withDatabase { db in
            try execute(db, """
                CREATE TABLE IF NOT EXISTS account_sync (
                    scope BLOB NOT NULL, category INTEGER NOT NULL, lookup BLOB NOT NULL,
                    sequence INTEGER NOT NULL DEFAULT 0, payload BLOB NOT NULL,
                    PRIMARY KEY(scope,category,lookup)
                );
                CREATE INDEX IF NOT EXISTS account_sync_order ON account_sync(scope,category,sequence);
                CREATE TABLE IF NOT EXISTS account_sync_key (
                    id INTEGER PRIMARY KEY CHECK(id=1), verifier BLOB NOT NULL
                );
                """)
            try statement(db, "INSERT OR IGNORE INTO account_sync_key(id,verifier) VALUES(1,?)") { stmt in
                try bind(stmt, 1, digest("YouDo sync key/" + backing.file.lastPathComponent))
                guard try !step(stmt) else { throw WorkspaceError.storage }
            }
            try verifyKey(db)
        }
    }

    func load() throws -> SyncReplica {
        try transaction(.read) { try load($0) }
    }

    private func load(_ db: OpaquePointer?) throws -> SyncReplica {
        try verifyKey(db)
        return try SyncReplica(baseline: rows(db, .baseline, as: SyncBaseline.self).first,
                        nodes: rows(db, .nodes, as: SyncRow.self), metadata: rows(db, .metadata, as: SyncValue.self),
                        actions: rows(db, .actions, as: SyncAction.self), tombstones: rows(db, .tombstones, as: SyncRow.self))
    }

    func discardBundle(_ bundle: SyncAction) throws {
        try transaction { db in
            let current = try load(db)
            guard let list = bundle.changes.first,
                  let index = current.actions.firstIndex(where: { $0.id == bundle.id && $0.problem != nil })
            else { throw WorkspaceError.changed }

            // A server record with the same ID cannot inherit edits to a discarded local record.
            var discarded = Set(bundle.changes.map(\.key))
            let listMatches = current.nodes.contains { $0.key == list.key && $0.value == list.desired }
            try delete(db, .actions, String(bundle.sequence))

            var followups = [SyncAction]()
            var deferredKeys = Set<String>()
            for var action in current.actions.dropFirst(index + 1) {
                let dependent = action.listAnchor == list.id || action.changes.contains { discarded.contains($0.key) }
                let destination = action.fields["destinationId"] == .string(list.id)
                let needsInbox = !listMatches && (destination || action.changes.contains { edit in
                    edit.kind == .task && (edit.original?["listId"].text == list.id || edit.desired?["listId"].text == list.id)
                })
                let followsRemoval = action.changes.contains { deferredKeys.contains($0.key) }
                guard dependent || needsInbox || followsRemoval else { continue }
                guard action.frozen == nil, action.receipt == nil else { throw WorkspaceError.changed }

                // Preserve task edits without removing an unrelated server list.
                if action.operation == "removeList", action.changes.first?.key == list.key, !listMatches {
                    for edit in action.changes.dropFirst() where !discarded.contains(edit.key) {
                        deferredKeys.insert(edit.key)
                        followups.append(SyncAction(generation: action.generation,
                            operation: edit.desired == nil ? "delete" : "patch", changes: [edit.redirectingList(list.id)]))
                    }
                    try delete(db, .actions, String(action.sequence))
                    continue
                }

                // Keep removals of other containers, omitting only discarded members.
                if ["removeGroup", "removeList"].contains(action.operation),
                   let target = action.changes.first, !discarded.contains(target.key) {
                    action.changes.removeAll { discarded.contains($0.key) }
                } else if dependent {
                    // Later edits may reference a successor created by this completion.
                    for edit in action.changes where edit.original == nil && edit.desired != nil {
                        discarded.insert(edit.key)
                    }

                    try delete(db, .actions, String(action.sequence))
                    continue
                }

                if needsInbox {
                    action.changes = action.changes.map { $0.redirectingList(list.id) }
                    for key in ["listId", "destinationId"] where action.fields[key] == .string(list.id) {
                        action.fields[key] = .string(Builtin.inbox.id)
                    }
                }

                // Keep subsequent edits behind their moves without changing unrelated requests.
                if followsRemoval {
                    deferredKeys.formUnion(action.changes.map(\.key))
                    try delete(db, .actions, String(action.sequence))
                    followups.append(action)
                    continue
                }
                try put(db, .actions, String(action.sequence), action, sequence: action.sequence)
            }
            for action in followups { _ = try add(db, action) }

            // Roll back the whole choice if any remaining edit breaks the workspace.
            _ = try load(db).workspace()
        }
    }

    func enqueue(_ draft: SyncAction) throws -> SyncAction {
        try transaction { db in
            try add(db, draft)
        }
    }

    func update(_ action: SyncAction, absorbing children: [SyncAction] = []) throws {
        try transaction { db in
            // Either the entire frozen upload survives a restart, or the original edits do.
            if !children.isEmpty {
                let queued: [SyncAction] = try rows(db, .actions, as: SyncAction.self)
                let unsent = Dictionary(uniqueKeysWithValues: queued.filter { $0.frozen == nil }.map { ($0.sequence, $0.id) })
                guard unsent[action.sequence] == action.id else { throw WorkspaceError.changed }
                for child in children {
                    guard unsent[child.sequence] == child.id else { throw WorkspaceError.changed }
                    try delete(db, .actions, String(child.sequence))
                }
            }
            try put(db, .actions, String(action.sequence), action, sequence: action.sequence)
        }
    }

    func remove(_ sequence: Int64, onlyUnsent: UUID? = nil) throws {
        try transaction { db in
            if let onlyUnsent {
                let action = try rows(db, .actions, as: SyncAction.self).first { $0.sequence == sequence }
                guard let action, action.id == onlyUnsent, action.frozen == nil else { throw WorkspaceError.changed }
            }
            try delete(db, .actions, String(sequence))
        }
    }

    func discardPending() throws { try transaction { try delete($0, .actions) } }

    func startTraversal() throws { try transaction { try delete($0, .staging) } }

    func stage(_ index: Int, data: Data) throws {
        try transaction { try put($0, .staging, String(index), data, sequence: Int64(index)) }
    }

    func install(_ final: SyncPage) throws {
        guard let cursor = final.cursor else { throw AccountError.invalidResponse }
        try transaction { db in
            // Page payloads can be large. Decode one at a time inside this transaction.
            let count = try statement(db, "SELECT count(*) FROM account_sync WHERE scope=? AND category=?") { stmt in
                try bindScope(stmt, .staging)
                guard try step(stmt) else { throw WorkspaceError.storage }
                return Int(sqlite3_column_int64(stmt, 0))
            }
            guard count == final.pageIndex + 1 else { throw AccountError.invalidResponse }
            if final.mode == "snapshot" {
                try delete(db, .nodes)
                try delete(db, .metadata)
                try delete(db, .tombstones)
            }
            for index in 0..<count {
                guard let raw = try rows(db, .staging, as: Data.self, sequence: index).first else {
                    throw AccountError.invalidResponse
                }
                let page = try JSONDecoder().decode(SyncPage.self, from: raw)
                guard page.pageIndex == index, page.readId == final.readId else { throw AccountError.invalidResponse }
                for row in page.changes {
                    if row.deleted {
                        try delete(db, .nodes, row.key)
                        try put(db, .tombstones, row.key, row)
                        if row.kind == .list {
                            try delete(db, .metadata, "content/" + row.id)
                            try delete(db, .metadata, "order/tasks/\(row.id)/open")
                            try delete(db, .metadata, "order/tasks/\(row.id)/done")
                        }
                        if row.kind == .group { try delete(db, .metadata, "order/lists/\(row.id)/all") }
                    } else { try put(db, .nodes, row.key, row); try delete(db, .tombstones, row.key) }
                }
                for item in page.metadata { try put(db, .metadata, Self.metadataKey(item), item) }
            }
            let baseline = SyncBaseline(generation: final.generation, cursor: cursor, through: final.through)
            if scope == "personal" {
                let confirmed = try SyncReplica(baseline: baseline, nodes: rows(db, .nodes, as: SyncRow.self),
                                                metadata: rows(db, .metadata, as: SyncValue.self), actions: [])
                _ = try confirmed.workspace()
            }
            for var action in try rows(db, .actions, as: SyncAction.self) {
                if let generation = action.generation, generation != final.generation {
                    action.problem = "generation_changed"
                    try put(db, .actions, String(action.sequence), action, sequence: action.sequence)
                } else if let receipt = action.receipt, receipt.committedThrough <= final.through {
                    try delete(db, .actions, String(action.sequence))
                }
            }
            try put(db, .baseline, "active", baseline)
            try delete(db, .staging)
        }
    }

    static func metadataKey(_ item: SyncValue) -> String {
        switch item["kind"].text {
        case "order": ["order", item["collection"].text ?? "", item["scopeId"].text ?? "", item["section"].text ?? ""].joined(separator: "/")
        case "content": "content/" + (item["listId"].text ?? "")
        default: "listInfo"
        }
    }

    private func add(_ db: OpaquePointer?, _ draft: SyncAction) throws -> SyncAction {
        let sequence: Int64 = try statement(db, "SELECT coalesce(max(sequence),0)+1 FROM account_sync WHERE scope=? AND category=?") { stmt in
            try bindScope(stmt, .actions)
            guard try step(stmt) else { throw WorkspaceError.storage }
            return sqlite3_column_int64(stmt, 0)
        }
        var action = draft
        action.sequence = sequence
        try put(db, .actions, String(sequence), action, sequence: sequence)
        return action
    }

    private enum Access { case read, write }

    private func transaction<T>(_ access: Access = .write, _ work: (OpaquePointer?) throws -> T) throws -> T {
        try backing.withDatabase { db in
            try execute(db, access == .write ? "BEGIN IMMEDIATE" : "BEGIN")
            do {
                let value = try work(db)
                try execute(db, "COMMIT")
                return value
            } catch {
                try? execute(db, "ROLLBACK")
                throw error
            }
        }
    }

    private func digest(_ string: String) -> Data {
        Data(HMAC<SHA256>.authenticationCode(for: Data(string.utf8), using: backing.key))
    }

    private func verifyKey(_ db: OpaquePointer?) throws {
        try statement(db, "SELECT verifier FROM account_sync_key WHERE id=1") { stmt in
            guard try step(stmt), let stored = sqlite3_column_blob(stmt, 0),
                  Data(bytes: stored, count: Int(sqlite3_column_bytes(stmt, 0))) ==
                    digest("YouDo sync key/" + backing.file.lastPathComponent)
            else { throw WorkspaceError.storage }
        }
    }

    private func context(_ table: Table, _ key: Data) -> Data {
        Data("YouDo account sync v1/\(backing.file.lastPathComponent)/\(scope)/\(table.rawValue)/".utf8) + key
    }

    private func put<T: Encodable>(_ db: OpaquePointer?, _ table: Table, _ id: String, _ value: T, sequence: Int64 = 0) throws {
        let key = digest(id)
        let data = try JSONEncoder().encode(value)
        let box = try AES.GCM.seal(data, using: backing.key, authenticating: context(table, key))
        let payload = try WorkspaceDatabase.combinedPayload(box)
        try statement(db, """
            INSERT INTO account_sync(scope,category,lookup,sequence,payload) VALUES(?,?,?,?,?)
            ON CONFLICT(scope,category,lookup) DO UPDATE SET sequence=excluded.sequence,payload=excluded.payload
            """) { stmt in
            try bindScope(stmt, table)
            try bind(stmt, 3, key)
            guard sqlite3_bind_int64(stmt, 4, sequence) == SQLITE_OK else { throw WorkspaceError.storage }
            try bind(stmt, 5, payload)
            guard try !step(stmt) else { throw WorkspaceError.storage }
        }
    }

    private func delete(_ db: OpaquePointer?, _ table: Table, _ id: String? = nil) throws {
        let sql = "DELETE FROM account_sync WHERE scope=? AND category=?" + (id == nil ? "" : " AND lookup=?")
        try statement(db, sql) { stmt in
            try bindScope(stmt, table)
            if let id { try bind(stmt, 3, digest(id)) }
            guard try !step(stmt) else { throw WorkspaceError.storage }
        }
    }

    private func rows<T: Decodable>(_ db: OpaquePointer?, _ table: Table, as type: T.Type,
                                    sequence: Int? = nil) throws -> [T] {
        let filter = sequence == nil ? "" : " AND sequence=?"
        let sql = "SELECT lookup,payload FROM account_sync WHERE scope=? AND category=?" + filter
        return try statement(db, sql + " ORDER BY sequence,lookup") { stmt in
            try bindScope(stmt, table)
            if let sequence {
                guard sqlite3_bind_int64(stmt, 3, Int64(sequence)) == SQLITE_OK else { throw WorkspaceError.storage }
            }
            var found = [T]()
            while try step(stmt) {
                guard let key = sqlite3_column_blob(stmt, 0), let bytes = sqlite3_column_blob(stmt, 1) else { throw WorkspaceError.storage }
                let lookup = Data(bytes: key, count: Int(sqlite3_column_bytes(stmt, 0)))
                let data = Data(bytes: bytes, count: Int(sqlite3_column_bytes(stmt, 1)))
                let plain = try AES.GCM.open(AES.GCM.SealedBox(combined: data), using: backing.key,
                                             authenticating: context(table, lookup))
                found.append(try JSONDecoder().decode(type, from: plain))
            }
            return found
        }
    }

    private func bindScope(_ stmt: OpaquePointer?, _ table: Table) throws {
        try bind(stmt, 1, digest(scope))
        guard sqlite3_bind_int(stmt, 2, table.rawValue) == SQLITE_OK else { throw WorkspaceError.storage }
    }

    private func bind(_ stmt: OpaquePointer?, _ column: Int32, _ data: Data) throws {
        let status = data.withUnsafeBytes { bytes in
            sqlite3_bind_blob(stmt, column, bytes.baseAddress, Int32(bytes.count), Self.transient)
        }
        guard status == SQLITE_OK else { throw WorkspaceError.storage }
    }

    private func step(_ stmt: OpaquePointer?) throws -> Bool {
        switch sqlite3_step(stmt) {
        case SQLITE_ROW: true
        case SQLITE_DONE: false
        default: throw WorkspaceError.storage
        }
    }

    private func statement<T>(_ db: OpaquePointer?, _ sql: String, _ work: (OpaquePointer?) throws -> T) throws -> T {
        var stmt: OpaquePointer?
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { throw WorkspaceError.storage }
        defer { sqlite3_finalize(stmt) }
        return try work(stmt)
    }

    private func execute(_ db: OpaquePointer?, _ sql: String) throws {
        guard sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK else { throw WorkspaceError.storage }
    }
}
