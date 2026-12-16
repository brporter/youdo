import Foundation
import XCTest
@testable import YouDo

final class ValueTests: XCTestCase {
    func testNestedValuesRetainTypesAndDefaults() throws {
        let values: [SyncValue] = [.null, .integer(2), .decimal(3.5), .bool(true), .string("Tea")]
        let payload = SyncValue.object(["values": .array(values)])
        let roundTrip: SyncValue = try SyncValue.encode(payload)
        XCTAssertEqual(roundTrip, payload)
        XCTAssertEqual(roundTrip["values"].items, values)
        XCTAssertEqual(roundTrip["missing"], .null)
        XCTAssertEqual(values.last?.text, "Tea")
        XCTAssertNil(values.first?.text)
        XCTAssertTrue(roundTrip.items.isEmpty)
        XCTAssertTrue(values[2].fields.isEmpty)
        XCTAssertEqual(SyncKind.allCases.map(\.collection), ["groups", "lists", "tasks"])
        XCTAssertLessThan(SyncVersion(12), SyncVersion(13))
        XCTAssertEqual(try SyncValue.encode(SyncVersion(Int64.max)), .string(String(Int64.max)))
    }

    func testCanonicalBase64() throws {
        let bytes = Data([251, 255])
        XCTAssertEqual(bytes.base64URL, "-_8")
        XCTAssertEqual(try Data(base64URL: bytes.base64URL), bytes)
        for invalid in ["-_8=", "+/8", "-_9", "*"] {
            XCTAssertThrowsError(try Data(base64URL: invalid))
        }
    }

    func testOnlyConsistentRowsAreAccepted() throws {
        let value = SyncValue.object(["id": .string("a")])
        func row(_ id: String, _ deleted: Bool, _ position: String?, _ value: SyncValue?) -> SyncRow {
            SyncRow(kind: .task, id: id, version: SyncVersion(1), deleted: deleted, position: position, value: value)
        }
        let valid = row("a", false, "-1", value)
        XCTAssertEqual(valid.key, "task/a")
        try valid.checked()
        try row("a", true, nil, nil).checked()
        for invalid in [row("", true, nil, nil), row("a/b", true, nil, nil), row("a", true, "0", nil),
                        row("a", true, nil, value), row("a", false, "01", value), row("b", false, "1", value)] {
            XCTAssertThrowsError(try invalid.checked())
        }
    }

    func testPagesRequireConsistentScopeAndSequence() throws {
        let generation = UUID()
        let read = UUID()
        let deleted = SyncRow(kind: .list, id: "a", version: SyncVersion(3), deleted: true, position: nil, value: nil)
        func page(_ index: Int, cursor: String? = nil, next: String? = nil, mode: String = "changes",
                  through: Int64 = 3, changes: [SyncRow] = []) -> SyncPage {
            SyncPage(mode: mode, scope: .init(type: "share", shareId: "id"), generation: generation,
                     readId: read, pageIndex: index, through: SyncVersion(through), changes: changes,
                     metadata: [], cursor: cursor, nextPage: next)
        }
        let first = page(0, next: "next")
        let final = page(1, cursor: "end", changes: [deleted])
        try first.checked(after: nil, share: "id", snapshot: false)
        try final.checked(after: first, share: "id", snapshot: false)
        XCTAssertThrowsError(try first.checked(after: nil, share: nil, snapshot: false))
        XCTAssertThrowsError(try final.checked(after: nil, share: "id", snapshot: false))
        XCTAssertThrowsError(try page(1, cursor: "end", through: 4).checked(after: first, share: "id", snapshot: false))
        for invalid in [page(0), page(0, cursor: "end", next: "next"), page(0, cursor: "../"),
                        page(0, cursor: "end", through: 2, changes: [deleted])] {
            XCTAssertThrowsError(try invalid.checked(after: nil, share: "id", snapshot: false))
        }
        let snapshot = page(0, cursor: "end", mode: "snapshot", changes: [deleted])
        XCTAssertThrowsError(try snapshot.checked(after: nil, share: "id", snapshot: true))
    }
}
