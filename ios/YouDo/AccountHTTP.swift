import Foundation

enum AccountHTTP {
    // Native requests never share browser cookies or follow redirects.
    static let shared = session()

    static func authorize(_ request: inout URLRequest, with credential: NativeCredential) {
        request.setValue("Bearer " + credential.token, forHTTPHeaderField: "Authorization")
        request.setValue(credential.account.id, forHTTPHeaderField: "X-YouDo-Account")
    }

    static func session() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpShouldSetCookies = false
        configuration.httpCookieStorage = nil
        configuration.urlCache = nil
        return URLSession(configuration: configuration, delegate: RejectRedirect(), delegateQueue: nil)
    }
}

enum HTTPStatus {
    static let success = 200...299
    static let unauthorized = 401
    static let notFound = 404
    static let preconditionFailed = 412
    private static let badRequest = 400
    private static let conflict = 409
    private static let gone = 410
    private static let contentTooLarge = 413
    private static let unprocessableContent = 422
    private static let preconditionRequired = 428

    static let requiringReview = [
        badRequest, notFound, conflict, gone, preconditionFailed,
        contentTooLarge, unprocessableContent, preconditionRequired
    ]
}
