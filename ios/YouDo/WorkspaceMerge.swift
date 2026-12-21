import Foundation

extension Workspace {
    // Match the upload service. Keep existing order and append new records.
    func addingBackup(_ backup: Self) throws -> Self {
        func append<T: Identifiable & Equatable>(_ current: [T], _ incoming: [T]) throws -> [T] {
            let existing = Dictionary(uniqueKeysWithValues: current.map { ($0.id, $0) })
            var records = current
            for record in incoming {
                guard let previous = existing[record.id] else {
                    records.append(record)
                    continue
                }
                guard previous == record else { throw WorkspaceError.changed }
            }
            return records
        }

        return try Self(tasks: append(tasks, backup.tasks), lists: append(lists, backup.lists),
                        groups: append(groups, backup.groups)).validated()
    }

    static func mergeRecords<T: Identifiable & Equatable>(_ base: [T], _ local: [T], _ remote: [T]) throws -> [T] {
        let before = Dictionary(uniqueKeysWithValues: base.map { ($0.id, $0) })
        let device = Dictionary(uniqueKeysWithValues: local.map { ($0.id, $0) })
        let server = Dictionary(uniqueKeysWithValues: remote.map { ($0.id, $0) })
        var merged: [T.ID: T] = [:]
        let ids = Set(before.keys).union(device.keys).union(server.keys)
        for id in ids {
            let original = before[id]
            let left = device[id]
            let right = server[id]
            if left == right || original == right { merged[id] = left }
            else if original == left { merged[id] = right }
            else { throw WorkspaceError.changed }
        }

        // Compare ordering of records that both devices retained. Use the side
        // that changed their order, then insert unique records near their peers.
        let shared = Set(before.keys).intersection(device.keys).intersection(server.keys).intersection(merged.keys)
        let baseOrder = base.map(\.id).filter { shared.contains($0) }
        let localOrder = local.map(\.id).filter { shared.contains($0) }
        let remoteOrder = remote.map(\.id).filter { shared.contains($0) }
        guard localOrder == remoteOrder || localOrder == baseOrder || remoteOrder == baseOrder
        else { throw WorkspaceError.changed }
        let (primary, secondary) = localOrder != baseOrder ? (local, remote) : (remote, local)
        var order = primary.map(\.id).filter { merged[$0] != nil }
        var included = Set(order)
        var previous: T.ID?
        for id in secondary.map(\.id) where merged[id] != nil {
            if included.insert(id).inserted {
                let position = previous.flatMap { order.firstIndex(of: $0) }.map { $0 + 1 } ?? 0
                order.insert(id, at: position)
            }
            previous = id
        }
        return order.compactMap { merged[$0] }
    }
}
