import CryptoKit
import Foundation
import Security
import SQLite3

struct GuestStore: Sendable {
    let file: URL
    let key: SymmetricKey
    private static let context = Data("YouDo guest workspace v1".utf8)

    static func open(account: String = "guest") throws -> Self {
        let file = try location(account: account)
        return try Self(file: file, key: deviceKey(account: account, existingStore: FileManager.default.fileExists(atPath: file.path)))
    }

    private static func location(account: String) throws -> URL {
        let root = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                               appropriateFor: nil, create: true)
        var directory = root.appendingPathComponent("YouDo", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                attributes: [.protectionKey: FileProtectionType.complete])
        var resources = URLResourceValues()
        resources.isExcludedFromBackup = true
        try directory.setResourceValues(resources)
        return directory.appendingPathComponent(account == "guest" ? "workspace.sqlite" : "account-\(account).sqlite")
    }

    static func deleteAccount(_ account: String) throws {
        guard account != "guest" else { throw WorkspaceError.storage }
        let database = try location(account: account)
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let file = URL(fileURLWithPath: database.path + suffix)
            if FileManager.default.fileExists(atPath: file.path) { try FileManager.default.removeItem(at: file) }
        }
        try KeychainEntry(service: "com.getyoudo.workspace", account: "device-key-" + account).clear()
    }

    func load() throws -> Workspace { try loadValue(Workspace.self)?.validated() ?? Workspace() }

    func loadValue<T: Decodable>(_ type: T.Type) throws -> T? {
        guard FileManager.default.fileExists(atPath: file.path) else { return nil }
        return try withDatabase { database in
            var table: OpaquePointer?
            guard sqlite3_prepare_v2(database, "SELECT 1 FROM sqlite_master WHERE type='table' AND name='guest_workspace'", -1, &table, nil) == SQLITE_OK
            else { throw WorkspaceError.storage }
            let exists = sqlite3_step(table)
            sqlite3_finalize(table)
            if exists == SQLITE_DONE { return nil }
            guard exists == SQLITE_ROW else { throw WorkspaceError.storage }
            var statement: OpaquePointer?
            guard sqlite3_prepare_v2(database, "SELECT payload FROM guest_workspace WHERE id = 1", -1, &statement, nil) == SQLITE_OK
            else { throw WorkspaceError.storage }
            defer { sqlite3_finalize(statement) }
            guard sqlite3_step(statement) == SQLITE_ROW, let blob = sqlite3_column_blob(statement, 0) else {
                throw WorkspaceError.storage
            }
            let ciphertext = Data(bytes: blob, count: Int(sqlite3_column_bytes(statement, 0)))
            let plaintext = try AES.GCM.open(AES.GCM.SealedBox(combined: ciphertext), using: key,
                                             authenticating: Self.context)
            return try JSONDecoder().decode(type, from: plaintext)
        }
    }

    func save(_ workspace: Workspace) throws { try saveValue(workspace.validated()) }

    func saveValue<T: Encodable>(_ value: T) throws {
        let bytes = try JSONEncoder().encode(value)
        let box = try AES.GCM.seal(bytes, using: key, authenticating: Self.context)
        let ciphertext = try Self.combinedPayload(box)
        try withDatabase { database in
            guard sqlite3_exec(database, """
                CREATE TABLE IF NOT EXISTS guest_workspace (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    payload BLOB NOT NULL
                )
                """, nil, nil, nil) == SQLITE_OK else { throw WorkspaceError.storage }
            var statement: OpaquePointer?
            let statementSQL = """
                INSERT INTO guest_workspace (id, payload) VALUES (1, ?)
                ON CONFLICT (id) DO UPDATE SET payload = excluded.payload
                """
            guard sqlite3_prepare_v2(database, statementSQL, -1, &statement, nil) == SQLITE_OK
            else { throw WorkspaceError.storage }
            defer { sqlite3_finalize(statement) }
            let result = ciphertext.withUnsafeBytes { bytes in
                guard sqlite3_bind_blob(statement, 1, bytes.baseAddress, Int32(bytes.count), nil) == SQLITE_OK
                else { return SQLITE_ERROR }
                let status = sqlite3_step(statement)
                sqlite3_clear_bindings(statement)
                return status
            }
            guard result == SQLITE_DONE else { throw WorkspaceError.storage }
        }
    }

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

    private static func deviceKey(account: String, existingStore: Bool) throws -> SymmetricKey {
        let identity: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "com.getyoudo.workspace",
            kSecAttrAccount as String: account == "guest" ? "guest-device-key" : "device-key-\(account)"
        ]
        var lookup = identity
        lookup[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(lookup as CFDictionary, &result)
        if status == errSecSuccess, let data = result as? Data, data.count == 32 {
            return SymmetricKey(data: data)
        }
        guard status == errSecItemNotFound, !existingStore else { throw WorkspaceError.storage }
        let key = SymmetricKey(size: .bits256)
        var item = identity
        item[kSecValueData as String] = key.withUnsafeBytes { Data($0) }
        item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        let inserted = SecItemAdd(item as CFDictionary, nil)
        if inserted == errSecDuplicateItem { return try deviceKey(account: account, existingStore: true) }
        guard inserted == errSecSuccess else { throw WorkspaceError.storage }
        return key
    }
}
