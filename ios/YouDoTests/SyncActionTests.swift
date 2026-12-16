import XCTest
@testable import YouDo

final class SyncActionTests: XCTestCase {
    private let task = TaskRecord(id: "a", title: "Read")
    private let baseline = SyncBaseline(generation: UUID(), cursor: "head", through: SyncVersion(17))

    private func replica(_ workspace: Workspace, metadata: [SyncValue] = []) throws -> SyncReplica {
        var rows = [SyncRow]()
        for kind in SyncKind.allCases {
            for (index, id) in workspace.syncIDs(kind).enumerated() {
                let value = try workspace.syncRecord(kind, id: id)
                rows.append(SyncRow(kind: kind, id: id, version: SyncVersion(Int64(index + 1)),
                                    deleted: false, position: String(index), value: value))
            }
        }
        return SyncReplica(baseline: baseline, nodes: rows, metadata: metadata, actions: [])
    }

    private func action(_ intent: SyncIntent, _ before: Workspace, _ after: Workspace,
                        metadata: [SyncValue] = []) throws -> SyncAction {
        try XCTUnwrap(SyncActions.prepare(intent, before: before, after: after, replica: replica(before, metadata: metadata)))
    }

    private func payload(_ draft: SyncAction, _ current: Workspace) throws -> SyncValue {
        var pending = draft
        let request = try XCTUnwrap(SyncActions.freeze(&pending, replica: replica(current)))
        return try JSONDecoder().decode(SyncValue.self, from: XCTUnwrap(request.body))
    }

    private func expectProblem(_ problem: String, _ draft: SyncAction, _ remote: Workspace,
                               file: StaticString = #filePath, line: UInt = #line) throws {
        var pending = draft
        XCTAssertNil(try SyncActions.freeze(&pending, replica: replica(remote)), file: file, line: line)
        XCTAssertEqual(pending.problem, problem, file: file, line: line)
    }

    func testCreateAndDeleteAreIdempotent() throws {
        let empty = Workspace()
        let populated = Workspace(tasks: [task])
        let changed = Workspace(tasks: [TaskRecord(id: "a", title: "Walk")])
        let intent = SyncIntent.edit(.task, "a")
        XCTAssertNil(try SyncActions.prepare(intent, before: empty, after: empty, replica: replica(empty)))
        var create = try action(intent, empty, populated)
        let request = try XCTUnwrap(SyncActions.freeze(&create, replica: replica(empty)))
        XCTAssertTrue(request.create)
        XCTAssertEqual(request.method, "PUT")
        XCTAssertEqual(request.segments, ["tasks", "a"])
        XCTAssertEqual(try payload(create, empty)["value"], try SyncValue.encode(task))
        XCTAssertNil(try SyncActions.freeze(&create, replica: replica(populated)))
        XCTAssertNil(create.problem)
        try expectProblem("already_exists", create, changed)
        var remove = try action(intent, populated, empty)
        let deletion = try XCTUnwrap(SyncActions.freeze(&remove, replica: replica(populated)))
        XCTAssertEqual(deletion.method, "DELETE")
        XCTAssertEqual(deletion.version, SyncVersion(1))
        XCTAssertNil(try SyncActions.freeze(&remove, replica: replica(empty)))
        try expectProblem("field_conflict", remove, changed)
        var current = try replica(populated)
        current.actions = [remove]
        XCTAssertEqual(try current.workspace(), empty)
        current.baseline = nil
        XCTAssertThrowsError(try SyncActions.freeze(&remove, replica: current))
    }

    func testPatchPreservesRemoteFieldsAndRejectsCollisions() throws {
        var old = task
        old.reminderDismissed = true
        old.reminder = 100
        var desired = old
        desired.title = "Write"
        desired.reminderDismissed = nil
        var remote = old
        remote.priority = true
        let before = Workspace(tasks: [old])
        let after = Workspace(tasks: [desired])
        var patch = try action(.edit(.task, "a"), before, after)
        let current = Workspace(tasks: [remote])
        XCTAssertEqual(try payload(patch, current), .object(["title": .string("Write"), "reminderDismissed": .bool(false)]))
        var overlaid = try replica(current)
        overlaid.actions = [patch]
        var merged = desired
        merged.priority = true
        XCTAssertEqual(try overlaid.workspace().tasks, [merged])
        XCTAssertNil(try SyncActions.freeze(&patch, replica: replica(after)))
        try expectProblem("deleted", patch, Workspace())
        remote.reminder = 500
        try expectProblem("field_conflict", patch, Workspace(tasks: [remote]))
        remote = old
        remote.title = "Travel"
        try expectProblem("field_conflict", patch, Workspace(tasks: [remote]))
        XCTAssertThrowsError(try SyncActions.mergeDraft(old, desired: desired, remote: remote))
    }

    func testStepEditsMergeIndependently() throws {
        var original = task
        original.steps = [TaskStep(id: "a", title: "First"), TaskStep(id: "b", title: "Second")]
        var local = original
        local.steps[0].done = true
        local.priority = true
        var remote = original
        remote.steps[1].title = "Later"
        remote.notes = "Keep me"
        let merged = try SyncActions.mergeDraft(original, desired: local, remote: remote)
        XCTAssertTrue(merged.steps[0].done)
        XCTAssertTrue(merged.priority)
        XCTAssertEqual(merged.steps[1].title, "Later")
        XCTAssertEqual(merged.notes, "Keep me")
        let patch = try action(.edit(.task, task.id), Workspace(tasks: [original]), Workspace(tasks: [local]))
        XCTAssertEqual(try payload(patch, Workspace(tasks: [remote]))["steps"], try SyncValue.encode(merged.steps))
        remote.steps[0].title = "Competing edit"
        try expectProblem("field_conflict", patch, Workspace(tasks: [remote]))
    }

    func testRecurrenceRequiresOriginalScheduleAndUnmodifiedSuccessor() throws {
        var recurring = task
        recurring.recurrence = .daily
        recurring.due = "2026-12-15"
        var completed = recurring
        completed.completedAt = 123
        completed.successorId = "next"
        let next = TaskRecord(id: "next", title: "Read", due: "2026-12-16", recurrence: .daily)
        let before = Workspace(tasks: [recurring, TaskRecord(id: "last", title: "Later")])
        let after = Workspace(tasks: [completed, next, before.tasks[1]])
        let intent = SyncIntent.completion("a", TimeZone(identifier: "America/Chicago")!)
        let complete = try action(intent, before, after)
        XCTAssertEqual(complete.operation, "completeRecurring")
        XCTAssertEqual(complete.changes.last?.afterId, "a")
        let command = try payload(complete, before)
        XCTAssertEqual(command["taskId"], .string("a"))
        XCTAssertEqual(command["timeZone"], .string("America/Chicago"))
        var current = try replica(before)
        current.actions = [complete]
        XCTAssertEqual(try current.workspace(), after)
        var changed = before
        changed.tasks[0].due = "2026-12-21"
        try expectProblem("recurrence_conflict", complete, changed)
        let reopen = try action(intent, after, before)
        XCTAssertEqual(reopen.operation, "reopenRecurring")
        XCTAssertEqual(try payload(reopen, after)["expectedSuccessorVersion"], .string("2"))
        changed = after
        changed.tasks[1].notes = "New notes"
        try expectProblem("recurrence_conflict", reopen, changed)
    }

    func testReorderRespectsListAndCompletionSection() throws {
        let completed = TaskRecord(id: "b", title: "Done", completedAt: 12)
        let last = TaskRecord(id: "c", title: "Plan")
        let before = Workspace(tasks: [task, completed, last])
        let after = Workspace(tasks: [last, completed, task])
        let order = try action(.reorder(.task, "c"), before, after)
        XCTAssertEqual(order.fields["section"], .string("open"))
        XCTAssertEqual(order.fields["beforeId"], .string("a"))
        XCTAssertEqual(order.fields["order"], .array([.string("c"), .string("a")]))
        let request = try payload(order, before)
        XCTAssertEqual(request["orderVersion"], .string("0"))
        XCTAssertNil(request.fields["order"])
        var current = try replica(before)
        current.actions = [order]
        XCTAssertEqual(try current.workspace(), after)
        try expectProblem("deleted", order, Workspace())
    }

    func testGroupAndListCommandsPreserveVersions() throws {
        let before = Workspace(tasks: [TaskRecord(id: "a", title: "Read", listId: "l")],
                               lists: [TaskList(id: "l", name: "Work", groupId: "g"),
                                       TaskList(id: "z", name: "Home", groupId: "g")],
                               groups: [ListGroup(id: "g", name: "First"), ListGroup(id: "h", name: "Second")])
        let metadata: [SyncValue] = [
            .object(["kind": .string("content"), "listId": .string("l"), "version": .string("9")]),
            .object(["kind": .string("order"), "collection": .string("lists"), "scopeId": .string("g"),
                     "section": .string("all"), "version": .string("14")]),
        ]
        var after = before
        after.groups.reverse()
        after.lists.reverse()
        let groupMove = try action(.reorder(.group, "h"), before, after)
        XCTAssertEqual(groupMove.fields["beforeId"], .string("g"))
        let listMove = try action(.reorder(.list, "l"), before, after, metadata: metadata)
        XCTAssertEqual(listMove.capacity, SyncVersion(14))
        XCTAssertEqual(listMove.fields["beforeId"], .null)
        after = before
        after.groups.removeFirst()
        after.lists[0].groupId = ""
        after.lists[1].groupId = ""
        let group = try action(.removeGroup("g"), before, after, metadata: metadata)
        XCTAssertEqual(group.changes.count, 3)
        XCTAssertEqual(try payload(group, before)["memberOrderVersion"], .string("14"))
        after = before
        after.lists.removeFirst()
        after.tasks[0].listId = "z"
        let list = try action(.removeList("l", "z"), before, after, metadata: metadata)
        XCTAssertEqual(list.changes.count, 2)
        let body = try payload(list, before)
        XCTAssertEqual(body["destinationId"], .string("z"))
        XCTAssertEqual(body["expectedContentVersion"], .string("9"))
        var conflicting = before
        conflicting.lists[0].name = "New"
        try expectProblem("field_conflict", list, conflicting)
    }

    func testTransfersUploadOnlyMissingRecordsAndSplitLargePayloads() throws {
        let before = Workspace(tasks: [task])
        var after = before
        after.tasks[0].title = "Edited"
        let intent = SyncIntent.transfer("mergeGuest", nil)
        XCTAssertNil(try SyncActions.prepare(intent, before: before, after: after, replica: replica(before)))
        after.tasks.append(TaskRecord(id: "new", title: "Import"))
        after.groups.append(ListGroup(id: "g", name: "Work"))
        let source: SyncValue = .object(["tasks": .array([.object([
            "id": .string("new"), "notes": .string(String(repeating: "x", count: 1_048_576)),
        ])])])
        var merge = try action(.transfer("mergeBackup", source), before, after)
        let request = try XCTUnwrap(SyncActions.freeze(&merge, replica: replica(before)))
        XCTAssertEqual(request.upload?.expectedHead, baseline.through)
        XCTAssertEqual(request.upload?.parts.count, 2)
        XCTAssertEqual(request.segments, ["uploads"])
        XCTAssertEqual(try payload(merge, before)["tasks"], source["tasks"])
        var restore = try action(.transfer("restoreSelection", nil), before, after)
        restore.fields["records"] = .array([.string("new")])
        XCTAssertEqual(try payload(restore, before), .object(restore.fields))
        restore.operation = "restoreTask"
        XCTAssertEqual(try payload(restore, before)["type"], .string("restoreTask"))
    }

    func testMigrationRequiresReviewForStructuralDeletes() throws {
        let base = Workspace(tasks: [task], groups: [ListGroup(id: "g", name: "Group")])
        let local = Workspace(tasks: [TaskRecord(id: "b", title: "Replace")])
        let cache = AccountCache(revision: 2, base: base, workspace: local)
        let changes = try SyncActions.migrate(cache, replica: replica(base))
        XCTAssertEqual(changes.map(\.operation), ["delete", "delete", "create"])
        XCTAssertEqual(changes.first?.problem, "migration_review")
        XCTAssertTrue(try SyncActions.migrate(cache, replica: replica(local)).isEmpty)
    }
}
