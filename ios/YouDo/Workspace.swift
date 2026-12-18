import Foundation

struct Workspace: Codable, Equatable, Sendable {
    var tasks: [TaskRecord] = []
    var lists: [TaskList] = []
    var groups: [ListGroup] = []

    func validated() throws -> Self {
        let listIDs = Set(lists.map(\.id))
        let groupIDs = Set(groups.map(\.id))
        let taskIDs = Set(tasks.map(\.id))
        guard listIDs.count == lists.count, groupIDs.count == groups.count, taskIDs.count == tasks.count,
              groups.allSatisfy({ validID($0.id) && hasText($0.name) }),
              lists.allSatisfy({ validID($0.id) && !Builtin.reserved.contains($0.id) && hasText($0.name)
                  && ($0.groupId.isEmpty || groupIDs.contains($0.groupId)) }),
              tasks.allSatisfy({ task in
                  validID(task.id) && hasText(task.title)
                  && (task.listId == "inbox" || listIDs.contains(task.listId))
                  && validDay(task.due) && validDay(task.selectedDate)
                  && (task.recurrence == .none || !task.due.isEmpty)
                  && [task.reminder, task.completedAt].compactMap { $0 }.allSatisfy { $0 >= -8_640_000_000_000_000 && $0 <= 8_640_000_000_000_000 }
                  && (task.anchorDay.map { (1...31).contains($0) } ?? true)
                  && (task.successorId.map { validID($0) && $0 != task.id } ?? true)
                  && Set(task.steps.map(\.id)).count == task.steps.count
                  && task.steps.allSatisfy { validID($0.id) && hasText($0.title) }
              }) else { throw WorkspaceError.invalid }
        return self
    }
}

enum WorkspaceError: Error { case invalid, storage, changed }

func hasText(_ text: String) -> Bool {
    text.unicodeScalars.contains { !$0.properties.isWhitespace && $0.value != 0xFEFF }
}

private func validID(_ value: String) -> Bool {
    value.range(of: #"\A[A-Za-z0-9_-]{1,80}\z"#, options: .regularExpression) != nil
}

private func validDay(_ value: String) -> Bool {
    if value.isEmpty { return true }
    let dates = TaskDates(timeZone: TimeZone(secondsFromGMT: 0)!)
    return dates.parse(value).map { dates.day($0) == value } ?? false
}

enum Builtin: String, CaseIterable, Identifiable {
    case today, inbox, upcoming, priority, completed

    var id: String { rawValue }
    var title: String { rawValue.capitalized }
    var icon: String {
        switch self {
        case .today: "sun.max"
        case .inbox: "tray"
        case .upcoming: "calendar"
        case .priority: "flag"
        case .completed: "checkmark.circle"
        }
    }
    static var reserved: Set<String> { Set(allCases.map(\.rawValue) + ["search"]) }
}

struct TaskList: Codable, Equatable, Sendable, Identifiable {
    var id = UUID().uuidString
    var name: String
    var groupId = ""
    var sort: ListSort = .manual
}

struct ListGroup: Codable, Equatable, Sendable, Identifiable {
    var id = UUID().uuidString
    var name: String
}

enum ListSort: String, CaseIterable, Codable, Identifiable, Sendable {
    case manual, date, priority, title
    var id: String { rawValue }
    var label: String { self == .date ? "Due date" : rawValue.capitalized }
}

struct TaskStep: Codable, Equatable, Sendable, Identifiable {
    var id = UUID().uuidString
    var title: String
    var done = false
}

enum Recurrence: String, CaseIterable, Codable, Identifiable, Sendable {
    case none = ""
    case daily, weekdays, weekly, monthly
    var id: String { rawValue }
    var label: String { self == .none ? "Never" : rawValue.capitalized }
}

struct TaskRecord: Codable, Equatable, Sendable, Identifiable {
    var id = UUID().uuidString
    var title: String
    var listId = "inbox"
    var due = ""
    var selectedDate = ""
    var recurrence: Recurrence = .none
    var reminder: Int64?
    var completedAt: Int64?
    var priority = false
    var reminderDelivered = false
    var reminderDismissed: Bool?
    var notes = ""
    var steps: [TaskStep] = []
    var anchorDay: Int?
    var successorId: String?

    enum CodingKeys: String, CodingKey {
        case id, title, listId, due, selectedDate, reminder, completedAt, priority, reminderDelivered
        case reminderDismissed, notes, steps, anchorDay, successorId
        case recurrence = "repeat"
    }

    var reminderTime: Int64 { reminder ?? 0 }
    var completionTime: Int64 { completedAt ?? 0 }

    func scheduledDay(_ dates: TaskDates) -> String {
        if !due.isEmpty { return due }
        if let reminder, !reminderDelivered { return dates.day(Date(milliseconds: reminder)) }
        return ""
    }
}

extension Date {
    init(milliseconds: Int64) { self.init(timeIntervalSince1970: Double(milliseconds) / 1_000) }
    var milliseconds: Int64 { Int64((timeIntervalSince1970 * 1_000).rounded()) }
}

extension DateComponents {
    var dayCount: Int { day ?? 0 }

    var dayString: String {
        String(format: "%04d-%02d-%02d", year ?? 0, month ?? 0, dayCount)
    }
}

struct TaskDates {
    private(set) var calendar: Calendar

    init(timeZone: TimeZone = .current) {
        calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
    }

    func day(_ date: Date) -> String {
        let parts = calendar.dateComponents([.year, .month, .day], from: date)
        return parts.dayString
    }

    func optionalDay(_ date: Date?) -> String {
        date.map(day) ?? ""
    }

    func parse(_ value: String) -> Date? {
        guard value.utf8.count == 10 else { return nil }
        let parts = value.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3, (1...9999).contains(parts[0]), (1...12).contains(parts[1]),
              (1...31).contains(parts[2]) else { return nil }
        return calendar.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2], hour: 12))
    }

    func nextDue(_ task: TaskRecord, after completion: Date) -> Date? {
        guard let due = parse(task.due), let finished = parse(day(completion)) else { return nil }
        let boundary = max(due, finished)
        switch task.recurrence {
        case .none: return nil
        case .daily: return calendar.date(byAdding: .day, value: 1, to: boundary)
        case .weekdays:
            var next = calendar.date(byAdding: .day, value: 1, to: boundary)
            while let date = next, calendar.isDateInWeekend(date) {
                next = calendar.date(byAdding: .day, value: 1, to: date)
            }
            return next
        case .weekly:
            let elapsed = calendar.dateComponents([.day], from: due, to: boundary).dayCount
            return calendar.date(byAdding: .day, value: (elapsed / 7 + 1) * 7, to: due)
        case .monthly:
            let anchor = task.anchorDay ?? calendar.component(.day, from: due)
            guard let first = calendar.dateInterval(of: .month, for: boundary)?.start else { return nil }
            func anchored(_ month: Date) -> Date? {
                guard let days = calendar.range(of: .day, in: .month, for: month),
                      let date = calendar.date(byAdding: .day, value: min(days.count, anchor) - 1, to: month) else { return nil }
                return parse(day(date))
            }
            if !calendar.isDate(due, equalTo: boundary, toGranularity: .month),
               let candidate = anchored(first), candidate > boundary { return candidate }
            return calendar.date(byAdding: .month, value: 1, to: first).flatMap(anchored)
        }
    }
}

extension Workspace {
    mutating func complete(_ id: String, now: Date, dates: TaskDates, newID: () -> String = { UUID().uuidString }) {
        guard let index = tasks.firstIndex(where: { $0.id == id && $0.completedAt == nil }) else { return }
        let original = tasks[index]
        tasks[index].completedAt = now.milliseconds
        guard let due = dates.parse(original.due), let next = dates.nextDue(original, after: now),
              validDay(dates.day(next)) else { return }
        var successor = original
        successor.id = newID()
        successor.completedAt = nil
        successor.successorId = nil
        successor.selectedDate = ""
        successor.due = dates.day(next)
        successor.anchorDay = original.anchorDay ?? dates.calendar.component(.day, from: due)
        successor.reminderDelivered = false
        successor.reminderDismissed = nil
        let shift = dates.calendar.dateComponents([.day], from: due, to: next).dayCount
        successor.reminder = original.reminder.flatMap {
            dates.calendar.date(byAdding: .day, value: shift, to: Date(milliseconds: $0))?.milliseconds
        }
        successor.steps = original.steps.map { TaskStep(id: $0.id, title: $0.title) }
        tasks[index].successorId = successor.id
        tasks.insert(successor, at: index + 1)
    }

    mutating func reopen(_ id: String) throws {
        guard let index = tasks.firstIndex(where: { $0.id == id && $0.completedAt != nil }) else { return }
        let successor = tasks[index].successorId
        if let successor, !tasks.contains(where: { $0.id == successor && $0.completedAt == nil }) {
            throw WorkspaceError.changed
        }
        tasks[index].completedAt = nil
        tasks[index].successorId = nil
        if let successor { tasks.removeAll { $0.id == successor } }
    }
}

extension Workspace {
    func upcomingReminders(at now: Date) -> [TaskRecord] {
        let limit = 60
        return Array(tasks.filter {
            $0.completedAt == nil && $0.reminderTime > now.milliseconds
        }.sorted { $0.reminderTime < $1.reminderTime }.prefix(limit))
    }

    func visibleTasks(view: String, sort: ListSort, query: String, today: String, dates: TaskDates) -> [TaskRecord] {
        switch view {
        case "today": return self.tasks.filter { $0.selectedDate == today }
        case "upcoming": return self.tasks.filter { $0.completedAt == nil && !$0.scheduledDay(dates).isEmpty }
            .sorted { $0.scheduledDay(dates) < $1.scheduledDay(dates) }
        case "priority": return self.tasks.filter { $0.priority && $0.completedAt == nil }
        case "completed": return self.tasks.filter { $0.completedAt != nil }.sorted { $0.completionTime > $1.completionTime }
        case "search":
            let term = searchKey(query)
            guard !term.isEmpty else { return [] }
            return self.tasks.filter { task in ([task.title, task.notes] + task.steps.map(\.title)).contains {
                searchKey($0).contains(term)
            } }
        default:
            let tasks = self.tasks.filter { $0.listId == view }
            switch sort {
            case .manual: return tasks
            case .date: return tasks.sorted { ($0.due.isEmpty ? "9999-99-99" : $0.due) < ($1.due.isEmpty ? "9999-99-99" : $1.due) }
            case .priority: return tasks.sorted { $0.priority && !$1.priority }
            case .title: return tasks.sorted { $0.title.localizedCompare($1.title) == .orderedAscending }
            }
        }
    }

    func matchingTasks(_ tasks: [TaskRecord], title: String) -> [TaskRecord] {
        let term = searchKey(title)
        guard !term.isEmpty else { return [] }

        // Keep the list's order within each match group, as on the web.
        var exact = [TaskRecord]()
        var prefix = [TaskRecord]()
        var partial = [TaskRecord]()
        for task in tasks {
            let name = searchKey(task.title)
            if name == term {
                exact.append(task)
            } else if name.hasPrefix(term) {
                prefix.append(task)
            } else if name.contains(term) {
                partial.append(task)
            }
        }

        return exact + prefix + partial
    }

    private func searchKey(_ value: String) -> String {
        value.split(whereSeparator: \.isWhitespace).joined(separator: " ").localizedLowercase
    }

    func suggestions(now: Date, dates: TaskDates) -> [(TaskRecord, String)] {
        let today = dates.day(now)
        let yesterday = dates.optionalDay(dates.calendar.date(byAdding: .day, value: -1, to: now))
        let reasons: [(String, (TaskRecord) -> Bool)] = [
            ("From yesterday", { $0.selectedDate == yesterday }),
            ("Overdue", { !$0.due.isEmpty && $0.due < today }),
            ("Due today", { $0.due == today }),
            ("Priority", { $0.priority })
        ]
        var eligible = self.tasks.filter { $0.completedAt == nil && $0.selectedDate != today }
        return reasons.flatMap { reason, matches in
            let found = eligible.filter(matches)
            eligible.removeAll(where: matches)
            return found.map { ($0, reason) }
        }
    }
}

extension Workspace {
    mutating func ungroup(_ group: String) {
        groups.removeAll { $0.id == group }
        for index in lists.indices where lists[index].groupId == group {
            lists[index].groupId = ""
        }
    }

    mutating func moveList(_ list: TaskList, direction: Int) {
        let siblings = lists.indices.filter { lists[$0].groupId == list.groupId }
        guard let position = siblings.firstIndex(where: { lists[$0].id == list.id }),
              siblings.indices.contains(position + direction) else { return }
        lists.swapAt(siblings[position], siblings[position + direction])
    }

    mutating func removeList(_ id: String, moveTo target: String?) {
        if let target {
            for index in tasks.indices where tasks[index].listId == id {
                tasks[index].listId = target
            }
        } else {
            tasks.removeAll { $0.listId == id }
        }
        lists.removeAll { $0.id == id }
    }

    func newTask(_ title: String, in view: String, today: String, due: String) -> TaskRecord? {
        let value = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard hasText(value) else { return nil }
        var task = TaskRecord(title: value)
        if view == "today" { task.selectedDate = today }
        if view == "priority" { task.priority = true }
        if view == "upcoming" { task.due = due }
        if lists.contains(where: { $0.id == view }) { task.listId = view }
        return task
    }
}
