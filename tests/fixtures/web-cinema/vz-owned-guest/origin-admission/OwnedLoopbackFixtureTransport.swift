import Foundation
import Darwin

// Separate local fixture transport, not a provider client. Exact loopback
// address+ephemeral port comes from the trusted invocation harness, never the
// guest, request URL, header, resolver output, or a general destination list.
// The local synthetic wire has one exact resource/token and immutable body.
// This is not TLS, HTTP, or a proof of actual provider origin authentication.
struct OwnedLoopbackEndpoint {
    let family: Int32
    let port: UInt16
    func address<T>(_ run: (UnsafePointer<sockaddr>, socklen_t) -> T) -> T {
        if family == AF_INET {
            var addr = sockaddr_in()
            addr.sin_family = sa_family_t(AF_INET); addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
            addr.sin_port = port.bigEndian; addr.sin_addr = in_addr(s_addr: INADDR_LOOPBACK.bigEndian)
            return withUnsafePointer(to: &addr) { p in p.withMemoryRebound(to: sockaddr.self, capacity: 1) { run($0, socklen_t(MemoryLayout<sockaddr_in>.size)) } }
        }
        precondition(family == AF_INET6)
        var addr = sockaddr_in6()
        addr.sin6_family = sa_family_t(AF_INET6); addr.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
        addr.sin6_port = port.bigEndian; addr.sin6_addr = in6addr_loopback
        return withUnsafePointer(to: &addr) { p in p.withMemoryRebound(to: sockaddr.self, capacity: 1) { run($0, socklen_t(MemoryLayout<sockaddr_in6>.size)) } }
    }
    func matchesPeer(_ fd: Int32) -> Bool {
        var remote = sockaddr_storage(), len = socklen_t(MemoryLayout<sockaddr_storage>.size)
        let rc = withUnsafeMutablePointer(to: &remote) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getpeername(fd, $0, &len) } }
        guard rc == 0, remote.ss_family == sa_family_t(family) else { return false }
        if family == AF_INET {
            return withUnsafePointer(to: &remote) { $0.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { $0.pointee.sin_port == port.bigEndian && $0.pointee.sin_addr.s_addr == INADDR_LOOPBACK.bigEndian } }
        }
        return withUnsafePointer(to: &remote) { $0.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) { x in
            let address = x.pointee.sin6_addr
            let a = withUnsafeBytes(of: address) { Data($0) }; let b = withUnsafeBytes(of: in6addr_loopback) { Data($0) }
            return x.pointee.sin6_port == port.bigEndian && x.pointee.sin6_scope_id == 0 && a == b
        } }
    }
}

struct OwnedLoopbackTopology {
    let document, asset, deny4, deny6: OwnedLoopbackEndpoint
    let nonce: String
    init(_ args: [String]) throws {
        guard args.count == 6, args[0] == "--reviewed-owned-loopback",
              args[1].count == 32, args[1].utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else {
            throw OwnedFixtureFailure.invalidInvocation
        }
        let ports = args.dropFirst(2).compactMap(UInt16.init)
        guard ports.count == 4, Set(ports).count == 4, ports.allSatisfy({ $0 >= 1024 }) else { throw OwnedFixtureFailure.invalidInvocation }
        nonce = args[1]
        document = .init(family: AF_INET, port: ports[0]); asset = .init(family: AF_INET6, port: ports[1])
        deny4 = .init(family: AF_INET, port: ports[2]); deny6 = .init(family: AF_INET6, port: ports[3])
    }
    func endpoint(_ resource: OwnedOriginResource) -> OwnedLoopbackEndpoint { resource == .document ? document : asset }
    static func body(_ resource: OwnedOriginResource) -> Data {
        switch resource {
        case .document: return Data("<!doctype html><title>Owned</title><main>MPW4-OWNED-FINITE-ORIGIN-V1</main>".utf8)
        case .asset: return Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/4GoAAAAASUVORK5CYII=")!
        }
    }
}

enum OwnedFixtureFailure: Error, Equatable {
    case invalidInvocation, system(Int32), deadline, invalidPeer, invalidFrame, closed, retired
}

/// Real local socket bound to one invocation-owned endpoint, no DNS or proxy.
/// A single absolute deadline covers connect+send+read; exact descriptor always
/// closes. No response leaves this function until bounded EOF and exact token,
/// identity and body are checked. No TLS/protocol fallback or redirect parser.
enum OwnedFixtureScene {
    case historicalOpaque, guestRenderer
    func body(_ resource: OwnedOriginResource) -> Data {
        guard self == .guestRenderer else { return OwnedLoopbackTopology.body(resource) }
        switch resource {
        case .document:
            return Data("""
<!doctype html><meta charset="utf-8"><title>MPW4 owned finite fixture</title>
<style>body{margin:0;display:grid;place-items:center;height:100vh;background:#162039;color:white;font:24px sans-serif}main{padding:32px;background:#452e73;border-radius:12px}img{display:block;margin:10px auto 0;image-rendering:pixelated}</style>
<main id="owned">MPW4-OWNED-RESOURCE-V1<img id="owned-asset" src="owned.png" width="32" height="32" alt=""></main>
""".utf8)
        case .asset:
            return Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAJElEQVR42mOQOLkOjjjzUuEIlzjDINRAjCJk8cGoYTQeBoUGAJHHNZA4vqGnAAAAAElFTkSuQmCC")!
        }
    }
}

struct OwnedVerifiedFixtureResponse {
    let envelope: OwnedResponseEnvelope
    let body: Data
}

struct OwnedLoopbackFixtureTransport {
    let topology: OwnedLoopbackTopology
    private func wait(_ fd: Int32, events: Int16, deadline: UInt64, retired: () -> Bool = { false }) throws {
        while true {
            guard !retired() else { throw OwnedFixtureFailure.retired }
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { throw OwnedFixtureFailure.deadline }
            var p = pollfd(fd: fd, events: events, revents: 0)
            let timeout = Int32(max(1, min(25, (deadline - now + 999_999) / 1_000_000)))
            let rc = poll(&p, 1, timeout)
            if rc == 0 || (rc < 0 && errno == EINTR) { continue }
            guard rc > 0 else { throw OwnedFixtureFailure.system(errno) }
            if p.revents & Int16(POLLNVAL) != 0 { throw OwnedFixtureFailure.closed }
            if p.revents & (events | Int16(POLLERR | POLLHUP)) != 0 { return }
        }
    }
    private func connectExact(_ endpoint: OwnedLoopbackEndpoint, deadline: UInt64, retired: () -> Bool = { false }) throws -> Int32 {
        guard !retired() else { throw OwnedFixtureFailure.retired }
        let fd = socket(endpoint.family, SOCK_STREAM, IPPROTO_TCP)
        guard fd >= 0 else { throw OwnedFixtureFailure.system(errno) }
        var success = false
        defer { if !success { close(fd) } }
        var one: Int32 = 1
        guard fcntl(fd, F_SETFL, O_NONBLOCK) == 0, fcntl(fd, F_SETFD, FD_CLOEXEC) == 0,
              setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size)) == 0 else { throw OwnedFixtureFailure.system(errno) }
        guard !retired() else { throw OwnedFixtureFailure.retired }
        let rc = endpoint.address { Darwin.connect(fd, $0, $1) }
        if rc != 0 {
            guard errno == EINPROGRESS || errno == EWOULDBLOCK else { throw OwnedFixtureFailure.system(errno) }
            try wait(fd, events: Int16(POLLOUT), deadline: deadline, retired: retired)
            var failure: Int32 = 0, len = socklen_t(MemoryLayout<Int32>.size)
            guard getsockopt(fd, SOL_SOCKET, SO_ERROR, &failure, &len) == 0 else { throw OwnedFixtureFailure.system(errno) }
            guard failure == 0 else { throw OwnedFixtureFailure.system(failure) }
        }
        guard !retired() else { throw OwnedFixtureFailure.retired }
        guard endpoint.matchesPeer(fd) else { throw OwnedFixtureFailure.invalidPeer }
        success = true
        return fd
    }

    /// The only deliberate pre-policy connection attempts are the two own deny
    /// canaries from the test entrypoint; OS denial (not general connection
    /// failure or timeout) is mandatory. No production callsite exists.
    func verifyIndependentDenial(_ endpoint: OwnedLoopbackEndpoint) throws {
        do {
            let fd = try connectExact(endpoint, deadline: DispatchTime.now().uptimeNanoseconds + 300_000_000)
            close(fd)
            throw OwnedFixtureFailure.invalidPeer
        } catch let error as OwnedFixtureFailure {
            guard error == .system(EPERM) || error == .system(EACCES) else { throw error }
        }
    }

    func exchange(_ ticket: OwnedConnectionTicket) throws -> OwnedResponseEnvelope {
        try verifiedExchange(ticket, scene: .historicalOpaque).envelope
    }

    func verifiedExchange(_ ticket: OwnedConnectionTicket, scene: OwnedFixtureScene,
                          retired: () -> Bool = { false }) throws -> OwnedVerifiedFixtureResponse {
        // Documentation pin remains a logical fixture role. It is never dialed.
        // Only the independently owned literal loopback mapping can be selected.
        let resource = ticket.resource
        guard ticket.destination == resource.address, ticket.host == resource.host, ticket.port == 443 else { throw OwnedFixtureFailure.invalidPeer }
        let deadline = DispatchTime.now().uptimeNanoseconds + 600_000_000
        let fd = try connectExact(topology.endpoint(resource), deadline: deadline, retired: retired)
        defer { close(fd) }
        let request = Data("MPW4/2 \(topology.nonce) \(resource.rawValue)\n".utf8)
        try request.withUnsafeBytes { buf in
            var offset = 0
            while offset < buf.count {
                try wait(fd, events: Int16(POLLOUT), deadline: deadline, retired: retired)
                guard !retired() else { throw OwnedFixtureFailure.retired }
                let n = send(fd, buf.baseAddress!.advanced(by: offset), buf.count - offset, 0)
                if n < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) { continue }
                guard n > 0 else { throw OwnedFixtureFailure.closed }
                offset += n
            }
        }
        guard !retired() else { throw OwnedFixtureFailure.retired }
        guard shutdown(fd, SHUT_WR) == 0 else { throw OwnedFixtureFailure.system(errno) }
        let expectedBody = scene.body(resource)
        let frame = Data("MPW4/2 200 \(topology.nonce) \(resource.rawValue) \(expectedBody.count)\n".utf8) + expectedBody
        var actual = Data(), bytes = [UInt8](repeating: 0, count: 512)
        while true {
            try wait(fd, events: Int16(POLLIN), deadline: deadline, retired: retired)
            guard !retired() else { throw OwnedFixtureFailure.retired }
            let n = bytes.withUnsafeMutableBytes { recv(fd, $0.baseAddress, $0.count, 0) }
            if n < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) { continue }
            guard n >= 0 else { throw OwnedFixtureFailure.system(errno) }
            if n == 0 { break }
            guard n <= frame.count - actual.count else { throw OwnedFixtureFailure.invalidFrame }
            actual.append(contentsOf: bytes.prefix(n))
            guard frame.starts(with: actual) else { throw OwnedFixtureFailure.invalidFrame }
        }
        guard !retired() else { throw OwnedFixtureFailure.retired }
        guard actual == frame else { throw OwnedFixtureFailure.invalidFrame }
        // Return only the verified actual payload, not an expected constant
        // substituted after transport. Fixed response equality above binds it.
        let receivedBody = Data(actual.suffix(expectedBody.count))
        return .init(envelope: .init(status: 200, contentType: resource.contentType, byteCount: receivedBody.count,
                                    redirectPresent: false, authChallengePresent: false), body: receivedBody)
    }
}
