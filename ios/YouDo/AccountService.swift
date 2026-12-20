import AuthenticationServices
import CryptoKit
import Foundation
import Security
import UIKit

struct NativeCredential: Codable, Sendable {
    struct Account: Codable, Sendable { let id: String; let provider: String }
    let token: String
    let account: Account
}

struct WorkspaceSnapshot: Decodable {
    let revision: Int64
    let workspace: Workspace
}

struct AccountCache: Codable, Sendable {
    var revision: Int64
    var base: Workspace
    var workspace: Workspace
    var pendingWorkspace: Workspace?
}

enum AccountError: Error { case authenticationFailed, invalidResponse, status(Int) }

@MainActor
final class AccountService: NSObject, ASWebAuthenticationPresentationContextProviding {
    let origin: URL
    private var authorization: ASWebAuthenticationSession?

    typealias Browser = @MainActor (URL, String, String) async throws -> URL
    typealias SessionFactory = @MainActor (
        URL, ASWebAuthenticationSession.Callback, @escaping ASWebAuthenticationSession.CompletionHandler
    ) -> ASWebAuthenticationSession
    static let systemSession: SessionFactory = ASWebAuthenticationSession.init(url:callback:completionHandler:)
    private let makeSession: SessionFactory
    private let browser: Browser?
    private let injectedSession: URLSession?

    convenience init(origin: URL, session: URLSession? = nil, browser: Browser? = nil) {
        self.init(origin: origin, session: session, browser: browser,
                  makeSession: Self.systemSession)
    }

    init(origin: URL, session: URLSession? = nil, browser: Browser? = nil, makeSession: @escaping SessionFactory) {
        self.makeSession = makeSession
        self.origin = origin
        self.injectedSession = session
        self.browser = browser
    }

    func transport(for credential: NativeCredential) -> SyncTransport {
        SyncTransport(origin: origin, credential: credential, injectedSession: injectedSession)
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return Self.anchor(in: scenes.flatMap(\.windows))
    }

    static func anchor(in windows: [UIWindow]) -> ASPresentationAnchor {
        windows.first(where: \.isKeyWindow) ?? ASPresentationAnchor()
    }

    func options() async throws -> ProviderOptions {
        try JSONDecoder().decode(ProviderOptions.self, from: await request("api/session"))
    }

    func nativeLogin(_ provider: String, authorize: (String) async throws -> String) async throws -> NativeCredential {
        let path = "api/v1/ios/" + provider
        let verifier = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0).base64URL }
        let challenge = Data(SHA256.hash(data: Data(verifier.utf8))).base64URL
        let body = try JSONEncoder().encode(["challenge": challenge])
        let data = try await request(path + "/challenge", method: "POST", body: body)
        struct Attempt: Decodable { let nonce: String }
        let nonce = try JSONDecoder().decode(Attempt.self, from: data).nonce
        let proof = try await authorize(nonce)
        let login = try JSONEncoder().encode(["nonce": nonce, "proof": proof, "verifier": verifier])
        let result = try await request(path + "/login", method: "POST", body: login)
        return try decodeCredential(result)
    }

    func signIn(provider: String) async throws -> NativeCredential {
        guard let host = origin.host(), origin.scheme == "https" else { throw AccountError.invalidResponse }
        let verifier = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0).base64URL }
        let state = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0).base64URL }
        let challenge = Data(SHA256.hash(data: Data(verifier.utf8))).base64URL
        var start = URLComponents(url: origin.appending(path: "auth/native").appending(path: provider),
                                  resolvingAgainstBaseURL: false)
        start?.queryItems = [URLQueryItem(name: "challenge", value: challenge), URLQueryItem(name: "state", value: state)]
        guard let url = start?.url else { throw AccountError.invalidResponse }
        let completionPath = origin.appending(path: "auth/native/complete").path()
        let callback = try await authenticateInBrowser(url, host: host, path: completionPath)
        let parameters = URLComponents(url: callback, resolvingAgainstBaseURL: false)?.queryItems ?? []
        guard callback.scheme == "https", callback.host() == host, callback.port == origin.port,
              callback.user == nil, callback.password == nil, callback.fragment == nil, callback.path() == completionPath,
              parameters.filter({ $0.name == "state" }).map(\.value) == [state]
        else { throw AccountError.invalidResponse }
        if parameters.contains(where: { $0.name == "error" }) { throw AccountError.authenticationFailed }
        guard parameters.filter({ $0.name == "code" }).count == 1,
              let code = parameters.first(where: { $0.name == "code" })?.value
        else { throw AccountError.invalidResponse }
        let body = try JSONEncoder().encode(["code": code, "verifier": verifier])
        return try decodeCredential(await request("api/v1/native-session", method: "POST", body: body))
    }

    private func decodeCredential(_ data: Data) throws -> NativeCredential {
        let credential = try JSONDecoder().decode(NativeCredential.self, from: data)
        guard credential.account.id.range(of: #"\A[1-9][0-9]*\z"#, options: .regularExpression) != nil
        else { throw AccountError.invalidResponse }
        return credential
    }

    private func authenticateInBrowser(_ url: URL, host: String, path: String) async throws -> URL {
        if let browser { return try await browser(url, host, path) }
        defer { authorization = nil }
        return try await withCheckedThrowingContinuation { (result: CheckedContinuation<URL, Error>) in
            let session = makeSession(url, .https(host: host, path: path)) {
                callback, error in
                if let callback { result.resume(returning: callback) }
                else { result.resume(throwing: error ?? AccountError.invalidResponse) }
            }
            session.presentationContextProvider = self
            session.prefersEphemeralWebBrowserSession = !path.hasSuffix("/auth/native/complete")
            self.authorization = session
            if !session.start() { result.resume(throwing: AccountError.invalidResponse) }
        }
    }

    func methods(_ credential: NativeCredential) async throws -> SignInMethods {
        let data = try await request("api/v1/sign-ins", credential: credential)
        return try JSONDecoder().decode(SignInMethods.self, from: data)
    }

    func prove(_ provider: String, credential: NativeCredential) async throws -> SignInReview {
        struct Ticket: Decodable { let id: String }
        let data = try await request("api/v1/sign-ins/" + provider, method: "POST", credential: credential)
        let id = try JSONDecoder().decode(Ticket.self, from: data).id
        guard let host = origin.host(), try Data(base64URL: id).count == 32 else { throw AccountError.invalidResponse }
        let completion = origin.appending(path: "auth/link/complete")
        let callback = try await authenticateInBrowser(origin.appending(path: "auth/link/" + id), host: host, path: completion.path())
        guard callback == completion else { throw AccountError.authenticationFailed }
        return try await review(id, credential: credential)
    }

    func review(_ id: String, credential: NativeCredential, version: String? = nil) async throws -> SignInReview {
        var input = ["id": id]
        input["version"] = version
        let data = try await request("api/v1/sign-ins", method: "POST", credential: credential, body: JSONEncoder().encode(input))
        var review = try JSONDecoder().decode(SignInReview.self, from: data)
        review.id = id
        return review
    }

    func prepareDeletion(_ credential: NativeCredential) async throws -> DeletionReceipt {
        let data = try await request("api/v1/account-deletions", method: "POST", credential: credential)
        let receipt = try JSONDecoder().decode(DeletionReceipt.self, from: data)
        guard try Data(base64URL: receipt.id).count == 32, try Data(base64URL: receipt.claim).count == 32
        else { throw AccountError.invalidResponse }
        return receipt
    }

    func confirmDeletion(_ receipt: DeletionReceipt) async throws {
        guard let host = origin.host() else { throw AccountError.invalidResponse }
        let start = origin.appending(path: "auth/delete/" + receipt.id)
        let completion = origin.appending(path: "auth/delete/complete")
        let callback = try await authenticateInBrowser(start, host: host, path: completion.path())
        if callback == completion.appending(queryItems: [URLQueryItem(name: "error", value: "auth_failed")]) {
            throw AccountError.authenticationFailed
        }
        guard callback == completion else { throw AccountError.invalidResponse }
    }

    func deletionStatus(_ receipt: DeletionReceipt) async throws -> DeletionOutcome {
        let data = try await request("api/v1/account-deletions/" + receipt.id, deletionClaim: receipt.claim)
        return try JSONDecoder().decode(DeletionOutcome.self, from: data)
    }

    func snapshot(_ credential: NativeCredential) async throws -> WorkspaceSnapshot {
        try decodeSnapshot(await request("api/workspace", credential: credential))
    }

    func save(_ workspace: Workspace, at revision: Int64, credential: NativeCredential) async throws -> WorkspaceSnapshot {
        struct SaveRequest: Encodable {
            let baseRevision: Int64
            let workspace: Workspace
        }
        let body = try JSONEncoder().encode(SaveRequest(baseRevision: revision, workspace: workspace))
        guard body.count <= 1_500_000 else { throw AccountError.status(413) }
        let saved = try decodeSnapshot(await request("api/workspace", method: "PUT", credential: credential, body: body))
        guard saved.revision == revision + 1, saved.workspace == workspace else { throw AccountError.invalidResponse }
        return saved
    }

    private func decodeSnapshot(_ data: Data) throws -> WorkspaceSnapshot {
        let snapshot = try JSONDecoder().decode(WorkspaceSnapshot.self, from: data)
        guard (0...9_007_199_254_740_991).contains(snapshot.revision) else { throw AccountError.invalidResponse }
        _ = try snapshot.workspace.validated()
        return snapshot
    }

    func signOut(_ credential: NativeCredential) async throws {
        _ = try await request("api/v1/native-session", method: "DELETE", credential: credential)
    }

    private func request(_ path: String, method: String = "GET", credential: NativeCredential? = nil,
                         body: Data? = nil, deletionClaim: String? = nil) async throws -> Data {
        let session = injectedSession ?? SyncTransport.session()
        defer { if injectedSession == nil { session.finishTasksAndInvalidate() } }
        var request = URLRequest(url: origin.appending(path: path), timeoutInterval: 15)
        request.httpMethod = method
        request.httpBody = body
        if body != nil { request.setValue("application/json", forHTTPHeaderField: "Content-Type") }
        if let deletionClaim { request.setValue(deletionClaim, forHTTPHeaderField: "X-YouDo-Deletion-Claim") }
        if let credential {
            request.setValue("Bearer " + credential.token, forHTTPHeaderField: "Authorization")
            request.setValue(credential.account.id, forHTTPHeaderField: "X-YouDo-Account")
        }
        let (data, response) = try await session.data(for: request)
        guard let status = (response as? HTTPURLResponse)?.statusCode else { throw AccountError.invalidResponse }
        guard (200...299).contains(status) else { throw AccountError.status(status) }
        return data
    }
}

final class RejectRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest) async -> URLRequest? { nil }
}

enum CredentialStore {
    static func load(origin: URL) throws -> NativeCredential? {
        guard let data = try KeychainEntry(service: "com.getyoudo.account", account: origin.absoluteString).read() else { return nil }
        return try JSONDecoder().decode(NativeCredential.self, from: data)
    }

    static func save(_ credential: NativeCredential, origin: URL) throws {
        try KeychainEntry(service: "com.getyoudo.account", account: origin.absoluteString).save(JSONEncoder().encode(credential))
    }

    static func clear(origin: URL) throws {
        try KeychainEntry(service: "com.getyoudo.account", account: origin.absoluteString).clear()
    }
}

struct KeychainEntry {
    var service: String
    var account: String

    private var query: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: service,
         kSecAttrAccount as String: account]
    }

    func read() throws -> Data? {
        var lookup = query
        lookup[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(lookup as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = result as? Data else { throw WorkspaceError.storage }
        return data
    }

    func save(_ data: Data) throws {
        let attributes = [kSecValueData as String: data]
        let update = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if update == errSecSuccess { return }
        guard update == errSecItemNotFound else { throw WorkspaceError.storage }
        var item = query
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        guard SecItemAdd(item as CFDictionary, nil) == errSecSuccess else { throw WorkspaceError.storage }
    }

    func clear() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw WorkspaceError.storage }
    }
}

struct DeletionReceipt: Codable {
    let id: String
    let claim: String
}

struct DeletionOutcome: Decodable {
    let completed: Bool
    let appleRevoked: Bool?
}

extension Data {
    var base64URL: String {
        base64EncodedString().replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    init(base64URL: String) throws {
        let value = base64URL.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        let padding = String(repeating: "=", count: (4 - value.utf8.count % 4) % 4)
        guard let bytes = Data(base64Encoded: value + padding), bytes.base64URL == base64URL
        else { throw AccountError.invalidResponse }
        self = bytes
    }
}
