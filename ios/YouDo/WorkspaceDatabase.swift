import CryptoKit
import Foundation
import SQLite3

struct WorkspaceDatabase: Sendable {
    let file: URL
    let key: SymmetricKey

    // Both stores persist the combined nonce, ciphertext and tag as one blob.
    static func combinedPayload(_ box: AES.GCM.SealedBox) throws -> Data {
        guard let payload = box.combined else { throw WorkspaceError.storage }
        return payload
    }

    func withDatabase<T>(_ work: (OpaquePointer?) throws -> T) throws -> T {
        var db: OpaquePointer?
        let status = sqlite3_open_v2(file.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil)
        defer { sqlite3_close(db) }
        guard status == SQLITE_OK else { throw WorkspaceError.storage }
        sqlite3_busy_timeout(db, 2_000)
        return try work(db)
    }
}
