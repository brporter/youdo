import AuthenticationServices
import SwiftUI
@preconcurrency import GoogleSignIn
@preconcurrency import MSAL

@MainActor
protocol GoogleLogin: AnyObject {
    var configuration: GIDConfiguration? { get set }
    func signIn(withPresenting: UIViewController, hint: String?, additionalScopes: [String]?, nonce: String?) async throws -> GIDSignInResult
}

@MainActor
protocol MicrosoftLogin {
    func acquireToken(with: MSALInteractiveTokenParameters) async throws -> MSALResult
}

extension GIDSignIn: GoogleLogin {}
extension MSALPublicClientApplication: MicrosoftLogin {}

@MainActor
struct SignInClients {
    var google: GoogleLogin = GIDSignIn.sharedInstance
    var microsoft: (MSALPublicClientApplicationConfig) throws -> MicrosoftLogin = MSALPublicClientApplication.init(configuration:)
}

struct ProviderOptions: Decodable {
    let providers: [String]
    let ios: [AppClient]?

    static let labels = ["apple": "Apple", "google": "Google", "microsoft": "Microsoft"]
}

struct AppClient: Decodable {
    let provider: String
    let client: String
    let server: String
    let issuer: String

    @MainActor
    static let handle: @MainActor (URL) -> Void = { url in
        if url.scheme == "msauth.com.getyoudo.ios" {
            MSALPublicClientApplication.handleMSALResponse(url, sourceApplication: nil)
            return
        }
        GIDSignIn.sharedInstance.handle(url)
    }

    var installed: Bool {
        if provider != "google" { return true }
        // The Google SDK raises an exception if its return scheme isn't registered.
        let types = Bundle.main.infoDictionary?["CFBundleURLTypes"] as? [[String: Any]]
        let schemes = types?.first?["CFBundleURLSchemes"] as? [String]
        return schemes?.contains(client.split(separator: ".").reversed().joined(separator: ".")) == true
    }

    typealias AppleRequest = @MainActor (ASAuthorizationRequest) async throws -> ASAuthorizationResult

    // The SDKs own presentation. Only a short-lived proof goes to YouDo.
    @MainActor
    func authenticate(_ nonce: String, apple: AppleRequest,
                      clients: SignInClients = SignInClients()) async throws -> String {
        if provider == "apple" {
            let request = ASAuthorizationAppleIDProvider().createRequest()
            request.requestedScopes = [.email]
            request.nonce = nonce
            guard case let .appleID(result) = try await apple(request) else { throw AccountError.authenticationFailed }
            return try Self.proof(result.authorizationCode)
        }

        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let presenter = scenes.compactMap(\.keyWindow).first?.rootViewController else { throw AccountError.authenticationFailed }
        if provider == "google" {
            let google = clients.google
            google.configuration = GIDConfiguration(clientID: client, serverClientID: server)
            return try await Self.token(google.signIn(withPresenting: presenter, hint: nil, additionalScopes: nil, nonce: nonce).user.idToken?.tokenString)
        }

        guard let url = URL(string: issuer) else { throw AccountError.invalidResponse }
        let authority = try MSALAADAuthority(url: url.deletingLastPathComponent())
        let config = MSALPublicClientApplicationConfig(clientId: client, redirectUri: "msauth.com.getyoudo.ios://auth", authority: authority)
        let app = try clients.microsoft(config)
        let web = MSALWebviewParameters(authPresentationViewController: presenter)
        let parameters = MSALInteractiveTokenParameters(scopes: ["email"], webviewParameters: web)
        parameters.extraQueryParameters = ["nonce": nonce]
        return try await Self.token(app.acquireToken(with: parameters).idToken)
    }

    static func proof(_ data: Data?) throws -> String {
        guard let data, let code = String(data: data, encoding: .utf8) else { throw AccountError.authenticationFailed }
        return try token(code)
    }

    static func token(_ value: String?) throws -> String {
        guard let value, !value.isEmpty else { throw AccountError.authenticationFailed }
        return value
    }

}

struct ProviderButton: View {
    static let height: CGFloat = 44
    static let radius: CGFloat = 8
    let label: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            // Reserve equal space on both sides so the title stays centered.
            Text("Sign in with " + label)
                .font(.body.weight(.medium))
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 44)
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity, minHeight: Self.height)
                .overlay(alignment: .leading) {
                    Image(label).resizable().scaledToFit()
                        .frame(width: 20, height: 20)
                        .padding(.leading, 12)
                        .accessibilityHidden(true)
                }
                .foregroundStyle(Color(white: 0.2))
                .background(.white, in: RoundedRectangle(cornerRadius: Self.radius))
                .overlay(RoundedRectangle(cornerRadius: Self.radius).strokeBorder(.gray, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }
}

struct AppleSignInButton: UIViewRepresentable {
    let action: () -> Void

    func makeUIView(context: Context) -> ASAuthorizationAppleIDButton {
        let button = ASAuthorizationAppleIDButton(type: .signIn, style: .whiteOutline)
        button.cornerRadius = ProviderButton.radius
        button.addAction(UIAction { _ in action() }, for: .touchUpInside)
        return button
    }

    func updateUIView(_ button: ASAuthorizationAppleIDButton, context: Context) {}
}
