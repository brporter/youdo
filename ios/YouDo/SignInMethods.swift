import SwiftUI

struct SignInMethods: Decodable {
    let methods: [String]
    let suggested: Bool
}

struct SignInReview: Decodable {
    struct Counts: Decodable {
        let lists: Int
        let tasks: Int
        let shares: Int
    }

    var id: String?
    let version: String
    let target: String
    let remove: Bool
    let workspaces: [Counts]
    let methods: [String]

    var action: String {
        if remove { return "Remove sign-in" }
        return workspaces.count > 1 ? "Merge accounts" : "Connect sign-in"
    }
}

struct SignInSettings: View {
    let model: WorkspaceModel
    let credential: NativeCredential

    var body: some View {
        Section("Sign-in methods") {
            if let review = model.signInReview {
                Text(review.remove ? "Remove \(review.target.capitalized) from this account?" :
                        "All these sign-ins will have full access. " +
                        Set(review.methods + [review.target]).sorted().map(\.capitalized).joined(separator: ", "))
                ForEach(review.workspaces.indices, id: \.self) { index in
                    let counts = review.workspaces[index]
                    Text("\(index == 0 ? "Current" : "Incoming") workspace — \(counts.tasks) tasks, \(counts.lists) lists, \(counts.shares) shares")
                }
                if review.workspaces.count > 1 {
                    Text("Sync all devices first. Merging is permanent. Other devices will sign out.")
                }
                Button(review.action, action: model.confirmSignIn)
                Button("Cancel", role: .cancel, action: model.cancelSignIn)
            } else if let methods = model.methods {
                Text("Signed in with " + credential.account.provider.capitalized)
                if methods.suggested { Text("Another sign-in may use your email. Verify both to connect them.") }
                if let options = model.options {
                    ForEach(options.providers, id: \.self) { name in
                        if name != credential.account.provider {
                            Button((methods.methods.contains(name) ? "Remove " : "Connect ") + name.capitalized,
                                   action: model.verifySignIn(name))
                        }
                    }
                }
            } else {
                Button("Manage sign-in methods", action: model.manageSignIns)
            }
            if let issue = model.methodMessage { Text(issue) }
        }.disabled(model.accountBusy)
    }
}
