import Foundation

enum SyncIntent {
    case edit(SyncKind, String)
    case completion(String, TimeZone)
    case reorder(SyncKind, String)
    case removeList(String, String?)
    case removeGroup(String)
    case transfer(String, SyncValue?)
}

extension Workspace {
    func syncRecord(_ kind: SyncKind, id: String) throws -> SyncValue? {
        switch kind {
        case .group: try groups.first { $0.id == id }.map(SyncValue.encode)
        case .list: try lists.first { $0.id == id }.map(SyncValue.encode)
        case .task: try tasks.first { $0.id == id }.map(SyncValue.encode)
        }
    }

    func syncIDs(_ kind: SyncKind) -> [String] {
        switch kind {
        case .group: groups.map(\.id)
        case .list: lists.map(\.id)
        case .task: tasks.map(\.id)
        }
    }
}

enum SyncActions {
    static func prepare(_ intent: SyncIntent, before: Workspace, after: Workspace, replica: SyncReplica) throws -> SyncAction? {
        guard before != after else { return nil }
        func edit(_ kind: SyncKind, _ id: String) throws -> SyncEdit {
            let ids = before.syncIDs(kind)
            let neighbor = ids.firstIndex(of: id).flatMap { $0 > 0 ? ids[$0 - 1] : nil }
            return try SyncEdit(kind: kind, id: id, original: before.syncRecord(kind, id: id),
                                desired: after.syncRecord(kind, id: id), afterId: neighbor)
        }
        func action(_ operation: String, _ changes: [SyncEdit], _ fields: [String: SyncValue] = [:],
                    count: SyncVersion? = nil) -> SyncAction {
            SyncAction(generation: replica.baseline?.generation, operation: operation, changes: changes,
                       fields: fields, capacity: count)
        }
        switch intent {
        case .edit(let kind, let id):
            let item = try edit(kind, id)
            return action(item.original == nil ? "create" : item.desired == nil ? "delete" : "patch", [item])
        case .completion(let id, let zone):
            let item = try edit(.task, id)
            if let successor = item.original?["successorId"].text {
                return try action("reopenRecurring", [item, edit(.task, successor)], ["successorId": .string(successor)])
            }
            if item.original?["completedAt"] == .null, item.original?["repeat"].text?.isEmpty == false {
                let successor = item.desired?["successorId"].text ?? UUID().uuidString
                var changes = [item]
                if item.desired?["successorId"].text != nil {
                    changes.append(SyncEdit(kind: .task, id: successor, original: nil,
                                            desired: try after.syncRecord(.task, id: successor), afterId: id))
                }
                return action("completeRecurring", changes, ["successorId": .string(successor), "timeZone": .string(zone.identifier),
                                                               "completedAt": item.desired?["completedAt"] ?? .null])
            }
            return action("patch", [item])
        case .removeList(let id, let destination):
            let items = try [edit(.list, id)] + before.tasks.filter { $0.listId == id }.map { try edit(.task, $0.id) }
            var fields: [String: SyncValue] = ["listId": .string(id), "disposition": .string(destination == nil ? "delete" : "move")]
            if let destination { fields["destinationId"] = .string(destination) }
            return action("removeList", items, fields, count: replica.metadataVersion("content/" + id))
        case .removeGroup(let id):
            let items = try [edit(.group, id)] + before.lists.filter { $0.groupId == id }.map { try edit(.list, $0.id) }
            return action("removeGroup", items, ["groupId": .string(id)], count: replica.metadataVersion("order/lists/\(id)/all"))
        case .reorder(let kind, let id):
            let item = try edit(kind, id)
            var fields: [String: SyncValue] = ["kind": .string(kind.rawValue), "id": .string(id)]
            let scope: String
            let section: String
            let ids: [String]
            switch kind {
            case .group:
                scope = ""; section = "all"; ids = after.groups.map(\.id)
            case .list:
                scope = item.original?["groupId"].text ?? ""; section = "all"
                fields["groupId"] = .string(scope)
                ids = after.lists.filter { $0.groupId == scope }.map(\.id)
            case .task:
                scope = item.original?["listId"].text ?? ""; section = item.original?["completedAt"] == .null ? "open" : "done"
                fields["listId"] = .string(scope)
                ids = after.tasks.filter { $0.listId == scope && ($0.completedAt == nil) == (section == "open") }.map(\.id)
            }
            fields["section"] = .string(section)
            let index = ids.firstIndex(of: id).map { $0 + 1 } ?? ids.count
            fields["beforeId"] = index < ids.count ? .string(ids[index]) : .null
            fields["order"] = .array(ids.map(SyncValue.string))
            return action("moveBefore", [item], fields,
                          count: replica.metadataVersion("order/\(kind.collection)/\(scope)/\(section)"))
        case .transfer(let operation, let source):
            var items = [SyncEdit]()
            for kind in SyncKind.allCases {
                let known = Set(before.syncIDs(kind))
                let incoming = Dictionary(uniqueKeysWithValues: (source?[kind.collection].items ?? []).compactMap { record in
                    record["id"].text.map { ($0, record) }
                })
                for id in after.syncIDs(kind) where !known.contains(id) {
                    if let value = incoming[id] {
                        items.append(SyncEdit(kind: kind, id: id, original: nil, desired: value))
                    } else { items.append(try edit(kind, id)) }
                }
            }
            return items.isEmpty ? nil : action(operation, items)
        }
    }

    static func migrate(_ cache: AccountCache, replica: SyncReplica) throws -> [SyncAction] {
        let remote = try replica.workspace()
        let source = remote == cache.pendingWorkspace ? remote : cache.base
        let local = cache.workspace
        var actions = [SyncAction]()
        for kind in SyncKind.allCases {
            let ids = (source.syncIDs(kind) + local.syncIDs(kind)).reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } }
            for id in ids {
                let original = try source.syncRecord(kind, id: id)
                let desired = try local.syncRecord(kind, id: id)
                guard original != desired, try desired != remote.syncRecord(kind, id: id) else { continue }
                let edit = SyncEdit(kind: kind, id: id, original: original, desired: desired)
                let unusual = (kind != .task && desired == nil) || original?["successorId"].text != desired?["successorId"].text
                actions.append(SyncAction(generation: replica.baseline?.generation,
                    operation: original == nil ? "create" : desired == nil ? "delete" : "patch",
                    changes: [edit], problem: unusual ? "migration_review" : nil))
            }
        }
        return actions
    }

    static func mergeSteps(_ original: SyncValue, _ desired: SyncValue, _ remote: SyncValue) throws -> SyncValue {
        func decode(_ value: SyncValue) throws -> [TaskStep] {
            try JSONDecoder().decode([TaskStep].self, from: JSONEncoder().encode(value))
        }
        let merged = try Workspace.mergeRecords(decode(original), decode(desired), decode(remote))
        return try SyncValue.encode(merged)
    }

    static func mergeDraft(_ original: TaskRecord, desired: TaskRecord, remote: TaskRecord) throws -> TaskRecord {
        let before = try SyncValue.encode(original)
        let local = try SyncValue.encode(desired)
        let server = try SyncValue.encode(remote)
        var fields = server.fields
        let keys = Set(before.fields.keys).union(local.fields.keys)
        for key in keys where before[key] != local[key] {
            if key == "steps" && server[key] != before[key] {
                fields[key] = try mergeSteps(before[key], local[key], server[key])
            } else if server[key] == before[key] || server[key] == local[key] {
                fields[key] = local.fields[key]
            } else { throw WorkspaceError.changed }
        }
        return try JSONDecoder().decode(TaskRecord.self, from: JSONEncoder().encode(fields))
    }

    static let listBundle = "createListWithTasks"

    // Include only unsent creates. Never change the payload of an attempted request.
    static func bundleTasks(_ action: inout SyncAction, replica: SyncReplica) -> [SyncAction] {
        guard action.operation == "create", let list = action.changes.first, list.kind == .list,
              !replica.nodes.contains(where: { $0.key == list.key }) else { return [] }
        // Crossing another create would change the order in combined views.
        let later = replica.actions.drop { $0.sequence <= action.sequence }
        let children = later.prefix { child in
            guard child.operation == "create", child.generation == action.generation,
                  child.frozen == nil, child.receipt == nil, child.problem == nil,
                  let task = child.changes.first, task.kind == .task else { return false }
            return task.desired?["listId"].text == list.id
        }
        if !children.isEmpty {
            action.operation = listBundle
            action.changes += children.flatMap(\.changes)
        }
        return Array(children)
    }

    static func freeze(_ action: inout SyncAction, replica: SyncReplica) throws -> FrozenSyncRequest? {
        guard let edit = action.changes.first, let baseline = replica.baseline else { throw WorkspaceError.changed }
        let records = Dictionary(uniqueKeysWithValues: replica.nodes.map { ($0.key, $0) })
        let row = records[edit.key]
        let path = [edit.kind.collection, edit.id]
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        func recordMatches(_ item: SyncEdit, _ current: SyncValue?) -> Bool {
            guard let current, let old = item.original else { return false }
            return old.fields.allSatisfy { current[$0.key] == $0.value }
        }
        var fields = action.fields
        let operation = action.operation
        switch operation {
        case "patch":
            guard let row, let remote = row.value, let desired = edit.desired, let original = edit.original else {
                action.problem = "deleted"; return nil
            }
            let changed = Set(original.fields.keys).union(desired.fields.keys).filter { original[$0] != desired[$0] }
            let reminders: Set = ["reminder", "reminderDelivered", "reminderDismissed"]
            if !reminders.isDisjoint(with: changed), reminders.contains(where: {
                remote[$0] != original[$0] && remote[$0] != desired[$0]
            }) {
                action.problem = "field_conflict"; action.remote = remote; return nil
            }
            var patch = [String: SyncValue]()
            for key in changed where remote[key] != desired[key] {
                if key == "steps" {
                    let steps = remote[key] == original[key] ? desired[key] : try? mergeSteps(original[key], desired[key], remote[key])
                    guard let steps else { action.problem = "field_conflict"; action.remote = remote; return nil }
                    patch[key] = .array(steps.items.map { step in
                        .object(step.fields.filter { ["id", "title", "done"].contains($0.key) })
                    })
                } else {
                    guard remote[key] == original[key] else {
                        action.problem = "field_conflict"; action.remote = remote; return nil
                    }
                    patch[key] = key == "reminderDismissed" && desired[key] == .null ? .bool(false) : desired[key]
                }
            }
            return patch.isEmpty ? nil : try FrozenSyncRequest(method: "PATCH", segments: path, body: encoder.encode(patch), version: row.version)
        case "create":
            if let row {
                if row.value != edit.desired { action.problem = "already_exists" }
                return nil
            }
            guard let desired = edit.desired else { throw WorkspaceError.invalid }
            return try FrozenSyncRequest(method: "PUT", segments: path,
                                         body: encoder.encode(["value": desired]), create: true)
        case "delete":
            guard let row else { return nil }
            guard recordMatches(edit, row.value) else { action.problem = "field_conflict"; action.remote = row.value; return nil }
            return FrozenSyncRequest(method: "DELETE", segments: path, body: nil, version: row.version)
        case "mergeBackup", "mergeGuest", "restoreSelection", listBundle:
            let payload: Data
            if operation == "restoreSelection" {
                payload = try encoder.encode(SyncValue.object(["records": fields["records"] ?? .array([])]))
            } else {
                var document = ["groups": [SyncValue](), "lists": [], "tasks": []]
                for changed in action.changes { if let desired = changed.desired { document[changed.kind.collection]?.append(desired) } }
                payload = try encoder.encode(document)
            }
            // The server validates and inserts this partial workspace in one transaction.
            let uploadOperation = operation == listBundle ? "mergeBackup" : operation
            let pieces = (payload.count + 1_048_575) / 1_048_576
            return FrozenSyncRequest(method: "POST", segments: ["uploads"], body: payload,
                                     upload: SyncUpload(operation: uploadOperation, expectedHead: baseline.through, start: UUID(),
                                                        parts: (0..<pieces).map { _ in UUID() }))
        case "restoreTask":
            break
        default:
            guard let row else { action.problem = "deleted"; return nil }
            if operation == "completeRecurring" || operation == "reopenRecurring" {
                let recurrence = ["listId", "due", "repeat", "anchorDay", "completedAt", "successorId",
                                  "reminder", "reminderDelivered", "reminderDismissed"]
                if recurrence.contains(where: { edit.original?[$0] != row.value?[$0] }) {
                    action.problem = "recurrence_conflict"; action.remote = row.value; return nil
                }
            } else if operation != "moveBefore" && !recordMatches(edit, row.value) {
                action.problem = "field_conflict"; action.remote = row.value; return nil
            }
            fields["expectedVersion"] = .string(String(row.version.value))
            if operation == "completeRecurring" || operation == "reopenRecurring" { fields["taskId"] = .string(edit.id) }
            if operation == "reopenRecurring" {
                guard action.changes.count == 2, let successor = records[action.changes[1].key],
                      recordMatches(action.changes[1], successor.value)
                else { action.problem = "recurrence_conflict"; return nil }
                fields["expectedSuccessorVersion"] = .string(String(successor.version.value))
            }
            if let version = action.capacity {
                let key = operation == "removeList" ? "expectedContentVersion" : operation == "removeGroup" ? "memberOrderVersion" : "orderVersion"
                fields[key] = .string(String(version.value))
            }
            fields.removeValue(forKey: "order")
        }
        fields["type"] = .string(operation)
        return try FrozenSyncRequest(method: "POST", segments: ["commands"], body: encoder.encode(fields))
    }
}

extension Workspace {
    mutating func saveDraft(_ draft: TaskRecord, baseline: TaskRecord) throws {
        guard let index = tasks.firstIndex(where: { $0.id == baseline.id }) else { throw WorkspaceError.changed }
        var desired = draft
        desired.title = desired.title.trimmingCharacters(in: .whitespacesAndNewlines)
        if desired.reminder != baseline.reminder {
            desired.reminderDelivered = false
            desired.reminderDismissed = nil
        }
        tasks[index] = try SyncActions.mergeDraft(baseline, desired: desired, remote: tasks[index])
    }
}
