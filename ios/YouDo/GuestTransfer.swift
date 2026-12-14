import CryptoKit
import Foundation

extension Workspace {
    func addingGuestWorkspace(_ guest: Workspace) throws -> Workspace {
        _ = try guest.validated()
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let transferID = Data(SHA256.hash(data: try encoder.encode(guest))).base64URL
        func copyID(_ kind: String, _ id: String) -> String {
            "guest-" + Data(SHA256.hash(data: Data("\(transferID)\n\(kind)\n\(id)".utf8))).base64URL
        }
        func conflicts<Record: Equatable & Identifiable>(_ incoming: [Record], _ existing: [Record],
                                                        project: (Record) -> Record) -> Set<String> where Record.ID == String {
            let indexed = Dictionary(uniqueKeysWithValues: existing.map { ($0.id, $0) })
            return Set(incoming.compactMap { record in
                indexed[record.id].flatMap { $0 == project(record) ? nil : record.id }
            })
        }
        func append<Record: Identifiable>(_ incoming: [Record], to existing: [Record]) -> [Record] {
            let ids = Set(existing.map(\.id))
            return existing + incoming.filter { !ids.contains($0.id) }
        }

        let copiedGroups = conflicts(guest.groups, groups) { $0 }
        func projectList(_ original: TaskList) -> TaskList {
            var list = original
            if copiedGroups.contains(list.groupId) { list.groupId = copyID("group", list.groupId) }
            return list
        }

        let copiedLists = conflicts(guest.lists, lists, project: projectList)
        func projectTask(_ original: TaskRecord) -> TaskRecord {
            var task = original
            if copiedLists.contains(task.listId) { task.listId = copyID("list", task.listId) }
            return task
        }
        var copiedTasks = conflicts(guest.tasks, tasks, project: projectTask)

        // A repeated task and its successor travel together when either one needs a copy.
        let guestTaskIDs = Set(guest.tasks.map(\.id))
        var related: [String: [String]] = [:]
        for task in guest.tasks {
            guard let successor = task.successorId, guestTaskIDs.contains(successor) else { continue }
            related[task.id, default: []].append(successor)
            related[successor, default: []].append(task.id)
        }
        var queue = Array(copiedTasks)
        while let id = queue.popLast() {
            for neighbor in related[id, default: []] where copiedTasks.insert(neighbor).inserted {
                queue.append(neighbor)
            }
        }
        let suffix = " (from this device)"
        let newGroups = guest.groups.map { original in
            var group = original
            if copiedGroups.contains(group.id) { group.id = copyID("group", group.id); group.name += suffix }
            return group
        }
        let newLists = guest.lists.map { original in
            var list = projectList(original)
            if copiedLists.contains(list.id) { list.id = copyID("list", list.id); list.name += suffix }
            return list
        }
        let newTasks = guest.tasks.map { original in
            var task = projectTask(original)
            if copiedTasks.contains(task.id) { task.id = copyID("task", task.id); task.title += suffix }
            if let successor = task.successorId, copiedTasks.contains(successor) {
                task.successorId = copyID("task", successor)
            }
            return task
        }
        return try Workspace(tasks: append(newTasks, to: tasks), lists: append(newLists, to: lists),
                             groups: append(newGroups, to: groups)).validated()
    }
}
