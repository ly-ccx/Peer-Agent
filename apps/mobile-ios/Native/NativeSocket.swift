import PeerMobileBindings
import Foundation
import os

private struct RelayFrame: Sendable {
    let routeHeader: Data

    init(host: String, device: String, token: Data) throws {
        var header = Data()
        for id in [host, device] {
            let bytes = id.utf8
            guard (1...128).contains(bytes.count), bytes.allSatisfy({
                (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || [45, 46, 95].contains($0)
            }) else { throw MobileError.Invalid }
            header.append(UInt8(bytes.count))
            header.append(contentsOf: bytes)
        }
        guard token.count == 32 else { throw MobileError.Invalid }
        header.append(token)
        routeHeader = header
    }

    var admission: Data { Data([1, 4]) + routeHeader }

    func encode(_ ciphertext: Data) throws -> Data {
        guard (16...3200).contains(ciphertext.count) else { throw MobileError.Invalid }
        return Data([1]) + routeHeader + ciphertext
    }

    func decode(_ frame: Data) throws -> Data {
        let header = Data([1]) + routeHeader
        guard frame.starts(with: header), (16...3200).contains(frame.count - header.count) else {
            throw MobileError.Authentication
        }
        return frame.dropFirst(header.count)
    }
}

private final class SocketHandshake: NSObject, URLSessionWebSocketDelegate, Sendable {
    private let ready = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))

    func wait() async throws {
        for await _ in ready.stream { return }
        throw MobileError.Offline
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?) {
        ready.continuation.yield(())
        ready.continuation.finish()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        ready.continuation.finish()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

private final class NativeWebSocket: Sendable {
    private let session: URLSession
    private let task: URLSessionWebSocketTask
    private let handshake: SocketHandshake
    private let relay: RelayFrame?

    init(url: URL, relay: RelayFrame?) {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 3
        configuration.httpShouldSetCookies = false
        configuration.urlCredentialStorage = nil
        configuration.tlsMinimumSupportedProtocolVersion = .TLSv13
        handshake = SocketHandshake()
        session = URLSession(configuration: configuration, delegate: handshake, delegateQueue: nil)
        task = session.webSocketTask(with: url)
        task.maximumMessageSize = 4096
        self.relay = relay
    }

    func open() async throws {
        task.resume()
        try await handshake.wait()
        if let relay {
            try await task.send(.data(relay.admission))
            guard case let .data(reply) = try await task.receive(), reply == Data([1]) else {
                throw MobileError.Authentication
            }
        }
    }

    func send(_ data: Data) async throws {
        guard (1...4096).contains(data.count) else { throw MobileError.Invalid }
        try await task.send(.data(relay?.encode(data) ?? data))
    }

    func receive() async throws -> Data {
        guard case let .data(frame) = try await task.receive(), !frame.isEmpty else { throw MobileError.Invalid }
        return try relay?.decode(frame) ?? frame
    }

    func close() { session.invalidateAndCancel() }

    deinit { session.invalidateAndCancel() }
}

@MainActor
private final class BonjourResolution: NSObject, NetServiceDelegate {
    private let service: NetService
    private var continuation: CheckedContinuation<URL, Error>?

    init(host: String) {
        service = NetService(domain: "local.", type: "_peer-daemon._tcp.", name: String(host.prefix(29)))
    }

    func resolve() async throws -> URL {
        try await withTaskCancellationHandler {
            try Task.checkCancellation()
            return try await withCheckedThrowingContinuation { continuation in
                self.continuation = continuation
                service.delegate = self
                service.resolve(withTimeout: 2)
            }
        } onCancel: {
            Task { @MainActor in self.finish(.failure(CancellationError())) }
        }
    }

    private func finish(_ result: Result<URL, Error>) {
        let waiting = continuation
        continuation = nil
        service.stop()
        waiting?.resume(with: result)
    }

    nonisolated func netServiceDidResolveAddress(_ sender: NetService) {
        Task { @MainActor in
            var components = URLComponents()
            components.scheme = "ws"
            components.host = service.hostName
            components.port = service.port
            components.path = "/peer"
            guard service.hostName != nil, (1...65535).contains(service.port), let url = components.url else {
                finish(.failure(MobileError.Invalid))
                return
            }
            finish(.success(url))
        }
    }

    nonisolated func netService(_ sender: NetService, didNotResolve errorDict: [String: NSNumber]) {
        Task { @MainActor in finish(.failure(MobileError.Offline)) }
    }
}

final class NativeSocketConnector: ForeignHostConnector, Sendable {
    private struct Sockets {
        var next: UInt64 = 0
        var active: [UInt64: NativeWebSocket] = [:]
    }
    private let sockets = OSAllocatedUnfairLock(initialState: Sockets())

    func dial(hostId: String, endpoint: Endpoint, relay: RelayRoutingAccess?) async throws -> UInt64 {
        let url: URL
        let route: RelayFrame?
        switch endpoint {
        case .lanMdns(service: "_peer-daemon._tcp.local."):
            url = try await BonjourResolution(host: hostId).resolve()
            route = nil
        case let .directTls(uri):
            url = try Self.tlsWebSocket(uri, expectedScheme: "https")
            route = nil
        case let .relay(uri):
            guard let relay else { throw MobileError.Authentication }
            url = try Self.tlsWebSocket(uri, expectedScheme: "wss")
            route = try RelayFrame(host: hostId, device: relay.routeId(), token: relay.exportToken())
        default:
            throw MobileError.Invalid
        }
        let socket = NativeWebSocket(url: url, relay: route)
        do {
            try await withTaskCancellationHandler {
                try await socket.open()
                try Task.checkCancellation()
            } onCancel: {
                socket.close()
            }
        } catch {
            socket.close()
            throw error
        }
        return sockets.withLock { registry in
            registry.next += 1
            registry.active[registry.next] = socket
            return registry.next
        }
    }

    func send(socketId: UInt64, frame: Data) async throws {
        try await socket(socketId).send(frame)
    }

    func receive(socketId: UInt64) async throws -> Data {
        try await socket(socketId).receive()
    }

    func close(socketId: UInt64) {
        sockets.withLock { $0.active.removeValue(forKey: socketId) }?.close()
    }

    private func socket(_ id: UInt64) throws -> NativeWebSocket {
        guard let socket = sockets.withLock({ $0.active[id] }) else { throw MobileError.Offline }
        return socket
    }

    private static func tlsWebSocket(_ uri: String, expectedScheme: String) throws -> URL {
        guard var components = URLComponents(string: uri), components.scheme == expectedScheme,
              components.host != nil, components.user == nil, components.password == nil,
              components.query == nil, components.fragment == nil else { throw MobileError.Invalid }
        components.scheme = "wss"
        guard let url = components.url else { throw MobileError.Invalid }
        return url
    }
}
