import Foundation

extension Workspace {
    static func merge(base: Self, local: Self, remote: Self) throws -> Self {
        if local == base { return remote }
        if remote == base || local == remote { return local }
        return try Self(tasks: mergeRecords(base.tasks, local.tasks, remote.tasks),
                        lists: mergeRecords(base.lists, local.lists, remote.lists),
                        groups: mergeRecords(base.groups, local.groups, remote.groups)).validated()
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
