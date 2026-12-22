import Foundation
import Network
import XCTest
@testable import YouDo

@MainActor
final class LiveSyncTests: XCTestCase {
    func testSocketWake() async throws {
        let options = NWProtocolWebSocket.Options()
        options.autoReplyPing = true
        options.setClientRequestHandler(.global()) { _, fields in
            let headers = Dictionary(uniqueKeysWithValues: fields.map { ($0.name.lowercased(), $0.value) })
            XCTAssertEqual(headers["authorization"], "Bearer fixture")
            XCTAssertEqual(headers["x-youdo-account"], "5")
            XCTAssertNil(headers["origin"])
            XCTAssertNil(headers["cookie"])
            return .init(status: .accept, subprotocol: nil)
        }
        let parameters = NWParameters.tcp
        parameters.defaultProtocolStack.applicationProtocols.insert(options, at: 0)
        parameters.requiredInterfaceType = .loopback
        let listener = try NWListener(using: parameters)
        let queue = DispatchQueue(label: "sync-test")
        listener.newConnectionHandler = { connection in
            connection.start(queue: queue)
            for message in ["ready", "changed"] {
                let frame = NWProtocolWebSocket.Metadata(opcode: .text)
                let context = NWConnection.ContentContext(identifier: message, metadata: [frame])
                connection.send(content: Data(message.utf8), contentContext: context, completion: .idempotent)
            }
        }
        listener.start(queue: queue)
        defer { listener.cancel() }
        for _ in 0..<100 where listener.state != .ready {
            try await Task.sleep(for: .milliseconds(20))
        }
        let port = try XCTUnwrap(listener.port)
        let origin = try XCTUnwrap(URL(string: "http://127.0.0.1:\(port)/developer"))
        let credential = NativeCredential(token: "fixture", account: .init(id: "5", provider: "test"))
        let transport = SyncTransport(origin: origin, credential: credential)
        var count = 0
        let observation = Task {
            await transport.observeChanges {
                count += 1
                if count == 2 {
                    withUnsafeCurrentTask { $0?.cancel() }
                }
            }
        }
        for _ in 0..<200 where count < 2 {
            try await Task.sleep(for: .milliseconds(20))
        }
        observation.cancel()
        await observation.value
        XCTAssertEqual(count, 2)
    }
}
