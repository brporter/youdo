import Foundation

extension SyncTransport {
    // A signal asks the existing sync coordinator to reconcile from its saved cursor.
    func observeChanges(_ wake: @MainActor @Sendable () -> Void) async {
        let session = injectedSession ?? Self.session()
        defer { if injectedSession == nil { session.invalidateAndCancel() } }

        var delay: TimeInterval = 1
        let maximumDelay: TimeInterval = 60
        while !Task.isCancelled {
            do {
                try await listen(session, delay: &delay, wake: wake)
            } catch {
                if Task.isCancelled { return }
            }

            // Keep reading during backoff. Old servers can still use the foreground timer.
            let retry = Duration.seconds(delay * Double.random(in: 1...1.5))
            let deadline = ContinuousClock.now + retry
            delay = min(maximumDelay, delay * 2)
            do {
                repeat {
                    _ = try await request(["wait"])
                    try Task.checkCancellation()
                    await wake()
                } while ContinuousClock.now < deadline
            } catch {
                try? await Task.sleep(until: deadline, clock: .continuous)
            }
        }
    }

    private func listen(_ session: URLSession, delay: inout TimeInterval, wake: @MainActor @Sendable () -> Void) async throws {
        var url = URLComponents(url: origin.appending(path: "api/v2/live"), resolvingAgainstBaseURL: false)
        url?.scheme = origin.scheme == "https" ? "wss" : "ws"
        guard let endpoint = url?.url else { throw AccountError.invalidResponse }

        var request = URLRequest(url: endpoint, timeoutInterval: 10)
        request.setValue("Bearer " + credential.token, forHTTPHeaderField: "Authorization")
        request.setValue(credential.account.id, forHTTPHeaderField: "X-YouDo-Account")
        let socket = session.webSocketTask(with: request)
        socket.maximumMessageSize = 128
        socket.resume()
        defer { socket.cancel(with: .goingAway, reason: nil) }

        try await withTaskCancellationHandler {
            while !Task.isCancelled {
                _ = try await socket.receive()
                delay = 1
                try Task.checkCancellation()
                await wake()
            }
        } onCancel: {
            socket.cancel(with: .goingAway, reason: nil)
        }
    }
}
