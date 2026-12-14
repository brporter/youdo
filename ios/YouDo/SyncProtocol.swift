import Foundation

enum SyncValue: Codable, Equatable, Sendable {
    case null, bool(Bool), integer(Int64), decimal(Double), string(String), array([Self]), object([String: Self])

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if value.decodeNil() { self = .null }
        else if let simple = try? value.decode(Bool.self) { self = .bool(simple) }
        else if let simple = try? value.decode(Int64.self) { self = .integer(simple) }
        else if let simple = try? value.decode(Double.self) { self = .decimal(simple) }
        else if let simple = try? value.decode(String.self) { self = .string(simple) }
        else if let array = try? value.decode([Self].self) { self = .array(array) }
        else { self = .object(try value.decode([String: Self].self)) }
    }

    func encode(to encoder: Encoder) throws {
        var out = encoder.singleValueContainer()
        switch self {
        case .null: try out.encodeNil()
        case .bool(let value): try out.encode(value)
        case .integer(let value): try out.encode(value)
        case .decimal(let value): try out.encode(value)
        case .string(let value): try out.encode(value)
        case .array(let value): try out.encode(value)
        case .object(let value): try out.encode(value)
        }
    }

    var fields: [String: Self] { if case .object(let value) = self { value } else { [:] } }
    var text: String? { if case .string(let value) = self { value } else { nil } }
    var items: [Self] { if case .array(let value) = self { value } else { [] } }
    subscript(_ name: String) -> Self { fields[name] ?? .null }

    static func encode<T: Encodable>(_ value: T) throws -> Self {
        try JSONDecoder().decode(Self.self, from: JSONEncoder().encode(value))
    }
}

struct SyncVersion: Codable, Equatable, Comparable, Sendable {
    let value: Int64

    init(_ value: Int64) { self.value = value }

    init(from decoder: Decoder) throws {
        let string = try decoder.singleValueContainer().decode(String.self)
        guard let number = Int64(string), number >= 0, String(number) == string else {
            throw AccountError.invalidResponse
        }
        value = number
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(String(value))
    }

    static func < (left: Self, right: Self) -> Bool { left.value < right.value }
}

enum SyncKind: String, Codable, CaseIterable, Sendable {
    case group, list, task
    var collection: String { rawValue + "s" }
}

struct SyncRow: Codable, Sendable {
    let kind: SyncKind
    let id: String
    let version: SyncVersion
    let deleted: Bool
    let position: String?
    let value: SyncValue?
    var key: String { kind.rawValue + "/" + id }

    func checked() throws {
        guard id.range(of: #"\A[A-Za-z0-9_-]{1,80}\z"#, options: .regularExpression) != nil else {
            throw AccountError.invalidResponse
        }
        if deleted {
            guard value == nil, position == nil else { throw AccountError.invalidResponse }
        } else {
            guard value?["id"].text == id, let position, let number = Int64(position), String(number) == position else {
                throw AccountError.invalidResponse
            }
        }
    }
}

struct SyncPage: Decodable, Sendable {
    struct Scope: Decodable, Sendable {
        let type: String
        let shareId: String?
    }
    let mode: String
    let scope: Scope
    let generation: UUID
    let readId: UUID
    let pageIndex: Int
    let through: SyncVersion
    let changes: [SyncRow]
    let metadata: [SyncValue]
    let cursor: String?
    let nextPage: String?

    func checked(after previous: Self?, share: String?, snapshot: Bool) throws {
        guard mode == (snapshot ? "snapshot" : "changes"),
              scope.type == (share == nil ? "personal" : "share"), scope.shareId == share,
              pageIndex == (previous.map { $0.pageIndex + 1 } ?? 0),
              previous.map({ $0.generation == generation && $0.through == through && $0.readId == readId }) ?? true,
              (cursor == nil) != (nextPage == nil),
              (cursor ?? nextPage)?.range(of: #"\A[A-Za-z0-9_-]{1,512}\z"#, options: .regularExpression) != nil
        else { throw AccountError.invalidResponse }
        for row in changes {
            try row.checked()
            guard row.version <= through, !snapshot || !row.deleted else { throw AccountError.invalidResponse }
        }
    }
}

struct SyncReceipt: Codable, Sendable {
    struct Affected: Codable, Sendable {
        let kind: SyncKind
        let id: String
        let version: SyncVersion
        let deleted: Bool
    }
    let mutationId: UUID
    let committedThrough: SyncVersion
    let affected: [Affected]
}

struct SyncHTTPError: Error {
    let status: Int
    let code: String?
    let retryAfter: TimeInterval?

    struct Payload: Decodable {
        struct Detail: Decodable { let code: String }
        let error: Detail
    }
}

struct FrozenSyncRequest: Codable, Sendable {
    var method: String
    var segments: [String]
    var body: Data?
    var version: SyncVersion? = nil
    var create = false
    var upload: SyncUpload? = nil
}

struct SyncUpload: Codable, Sendable {
    let operation: String
    let expectedHead: SyncVersion
    let start: UUID
    let parts: [UUID]
    var uploadId: UUID?
}

struct SyncTransport: Sendable {
    let origin: URL
    let credential: NativeCredential
    var share: String? = nil
    var injectedSession: URLSession? = nil

    func request(_ path: [String], method: String = "GET", query: [URLQueryItem] = [],
                 body: Data? = nil, type: String = "application/json", key: UUID? = nil, generation: UUID? = nil,
                 version: SyncVersion? = nil, create: Bool = false) async throws -> Data {
        let scope = share.map { ["shares", $0] } ?? []
        let segments = ["api", "v2"] + scope + path
        guard segments.allSatisfy({ $0.range(of: #"\A[A-Za-z0-9_-]{1,512}\z"#, options: .regularExpression) != nil }),
              var components = URLComponents(url: origin.appending(path: segments.joined(separator: "/")), resolvingAgainstBaseURL: false)
        else { throw AccountError.invalidResponse }
        if !query.isEmpty { components.queryItems = query }
        guard let url = components.url else { throw AccountError.invalidResponse }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 30)
        request.httpMethod = method
        request.httpBody = body
        request.setValue("Bearer " + credential.token, forHTTPHeaderField: "Authorization")
        request.setValue(credential.account.id, forHTTPHeaderField: "X-YouDo-Account")
        if body != nil { request.setValue(type, forHTTPHeaderField: "Content-Type") }
        if let key { request.setValue(key.uuidString.lowercased(), forHTTPHeaderField: "Idempotency-Key") }
        if let generation { request.setValue(generation.uuidString.lowercased(), forHTTPHeaderField: "X-YouDo-Generation") }
        if let version { request.setValue("\"\(version.value)\"", forHTTPHeaderField: "If-Match") }
        if create { request.setValue("*", forHTTPHeaderField: "If-None-Match") }
        let session = injectedSession ?? Self.session()
        defer { if injectedSession == nil { session.finishTasksAndInvalidate() } }
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else { throw AccountError.invalidResponse }
        guard (200...299).contains(http.statusCode) else {
            let error = try? JSONDecoder().decode(SyncHTTPError.Payload.self, from: data)
            throw SyncHTTPError(status: http.statusCode, code: error?.error.code,
                                retryAfter: http.value(forHTTPHeaderField: "Retry-After").flatMap(TimeInterval.init))
        }
        return data
    }

    static func session() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpShouldSetCookies = false
        configuration.httpCookieStorage = nil
        configuration.urlCache = nil
        return URLSession(configuration: configuration, delegate: RejectRedirect(), delegateQueue: nil)
    }
}
