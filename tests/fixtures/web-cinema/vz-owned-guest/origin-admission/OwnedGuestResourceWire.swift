import Foundation
import Darwin

// Fixed vsock protocol for the two owned synthetic scene resources only. No
// guest URL, hostname, path, header, address, filesystem or proxy authority.
struct OwnedGuestLeaseProfile {
    let main, revoked, expired: UUID
    init(main: UUID, revoked: UUID, expired: UUID) throws {
        guard Set([main, revoked, expired]).count == 3,
              [main, revoked, expired].allSatisfy({ $0.uuidString != "00000000-0000-0000-0000-000000000000" }) else {
            throw OwnedAdmissionRefusal.invalidLease
        }
        self.main = main; self.revoked = revoked; self.expired = expired
    }
}

struct OwnedGuestResourceClaim: Equatable {
    let lease: UUID
    let generation: UInt64
    let resource: OwnedOriginResource
    private var prefix: String { "MPW4/3 \(lease.uuidString.lowercased()) \(generation) \(resource.rawValue)" }
    var bytes: Data { Data((prefix + "\n").utf8) }
    func response(_ body: Data) -> Data {
        Data("MPW4/3 200 \(lease.uuidString.lowercased()) \(generation) \(resource.rawValue) \(body.count)\n".utf8) + body
    }
    static let maxRequest = 96
    static func parse(_ bytes: Data, eof: Bool) -> Self? {
        guard eof, bytes.count <= maxRequest, bytes.last == 10,
              bytes.dropLast().allSatisfy({ $0 >= 32 && $0 <= 126 }),
              let line = String(data: bytes.dropLast(), encoding: .ascii) else { return nil }
        let x = line.split(separator: " ", omittingEmptySubsequences: false)
        guard x.count == 4, x[0] == "MPW4/3", let uuid = UUID(uuidString: String(x[1])),
              let generation = UInt64(x[2]), (1...3).contains(generation),
              let resource = OwnedOriginResource(rawValue: String(x[3])) else { return nil }
        let claim = Self(lease: uuid, generation: generation, resource: resource)
        return bytes == claim.bytes ? claim : nil
    }
}

enum OwnedGuestWireOutcome: String {
    case document, asset, malformed, foreign, revoked, expired, replay, stopped, refused, transportFailure
}

/// Owned by exactly one serial broker worker. Main lease starts on the first
/// authenticated, canonical main resource; two other invocation-owned tokens
/// are deliberate pre-revoked and expired fixtures. All session failures are
/// terminal, no automatic retry; counts never represent real network traffic
/// until separate actual connector/guest proof.
struct OwnedGuestResourceCore {
    let profile: OwnedGuestLeaseProfile
    private var active: OwnedOriginAdmission?
    private(set) var attempts = 0
    private(set) var outcomes: [OwnedGuestWireOutcome] = []
    static let maxAttempts = 8
    var accepted: Int { outcomes.filter({ $0 == .document || $0 == .asset }).count }

    mutating func process(_ frame: Data, eof: Bool, now: () -> UInt64,
                          retired: () -> Bool, connector: (OwnedConnectionTicket) throws -> OwnedVerifiedFixtureResponse)
    -> (OwnedGuestWireOutcome, Data?) {
        guard attempts < Self.maxAttempts, !retired() else { return (.stopped, nil) }
        attempts += 1
        guard let claim = OwnedGuestResourceClaim.parse(frame, eof: eof) else { outcomes.append(.malformed); return (.malformed, nil) }
        let r = claim.resource
        let request = OwnedOriginRequest(lease: claim.lease, generation: claim.generation,
            resourceID: r.rawValue, scheme: "https", host: r.host, port: 443, path: r.path,
            method: "GET", hasBody: false, hasForwardedHeaders: false)
        let begin = now()
        // These two exact developer fixture leases really run through the
        // same policy. They are not manufactured refusal labels. No connector
        // can be reached even if the negative unexpectedly admits.
        if claim.lease == profile.revoked && claim.generation == 2 {
            do {
                guard begin < UInt64.max else { throw OwnedAdmissionRefusal.invalidLease }
                var state = try OwnedOriginAdmission(lease: claim.lease, generation: 2, start: begin, deadline: begin+1)
                _ = state.retire()
                _ = try state.admit(request, now: begin)
            } catch let error as OwnedAdmissionRefusal where error == .terminal {
                outcomes.append(.revoked); return (.revoked, nil)
            } catch { }
            outcomes.append(.refused); return (.refused, nil)
        }
        if claim.lease == profile.expired && claim.generation == 3 {
            do {
                guard begin > 0 else { throw OwnedAdmissionRefusal.invalidLease }
                var state = try OwnedOriginAdmission(lease: claim.lease, generation: 3, start: begin-1, deadline: begin)
                _ = try state.admit(request, now: begin)
            } catch let error as OwnedAdmissionRefusal where error == .expired {
                outcomes.append(.expired); return (.expired, nil)
            } catch { }
            outcomes.append(.refused); return (.refused, nil)
        }
        guard claim.lease == profile.main, claim.generation == 1 else { outcomes.append(.foreign); return (.foreign, nil) }
        do {
            if active == nil {
                guard begin <= UInt64.max - OwnedOriginAdmission.maxLeaseNanoseconds else {
                    outcomes.append(.refused); return (.refused, nil)
                }
                active = try .init(lease: profile.main, generation: 1, start: begin,
                                   deadline: begin + OwnedOriginAdmission.maxLeaseNanoseconds)
            }
            guard !retired() else { _ = active?.retire(); outcomes.append(.stopped); return (.stopped, nil) }
            let resolution = try active!.admit(request, now: now())
            // Exact synthetic role pin, not a guest address/DNS answer.
            let ticket = try active!.pin(resolution, answers: [r.address], now: now())
            var received: OwnedVerifiedFixtureResponse?
            try active!.begin(ticket, now: now()) { exact in
                guard !retired() else { throw OwnedFixtureFailure.retired }
                received = try connector(exact)
            }
            guard !retired(), let received, received.body == OwnedFixtureScene.guestRenderer.body(r) else {
                _ = active?.retire(); outcomes.append(.transportFailure); return (.transportFailure, nil)
            }
            try active!.complete(ticket, envelope: received.envelope, now: now())
            let outcome: OwnedGuestWireOutcome = r == .document ? .document : .asset
            outcomes.append(outcome)
            return (outcome, claim.response(received.body))
        } catch {
            _ = active?.retire()
            let result: OwnedGuestWireOutcome
            switch error as? OwnedAdmissionRefusal {
            case .connectorFailed: result = .transportFailure
            case .terminal: result = .replay
            default: result = .refused
            }
            outcomes.append(result); return (result, nil)
        }
    }
}

/// Exact already-owned socket FD only; bounded absolute deadline, no socket
/// opens or descriptor ownership. VZ wrapper closes only its own connection.
struct OwnedGuestFrameIO {
    let fd: Int32
    let deadline: UInt64
    let retired: () -> Bool
    init(fd: Int32, retired: @escaping () -> Bool) throws {
        guard fd >= 0, fcntl(fd, F_SETFL, O_NONBLOCK) == 0 else { throw OwnedFixtureFailure.invalidInvocation }
        var one: Int32 = 1
        guard setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size)) == 0 else { throw OwnedFixtureFailure.system(errno) }
        self.fd = fd; self.retired = retired; deadline = DispatchTime.now().uptimeNanoseconds + 1_500_000_000
    }
    private func wait(_ events: Int16) throws {
        while true {
            guard !retired() else { throw OwnedFixtureFailure.retired }
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { throw OwnedFixtureFailure.deadline }
            var p = pollfd(fd: fd, events: events, revents: 0)
            let rc = poll(&p, 1, Int32(min(25, max(1, (deadline-now+999_999)/1_000_000))))
            if rc == 0 || (rc < 0 && errno == EINTR) { continue }
            guard rc > 0, p.revents & Int16(POLLNVAL) == 0 else { throw OwnedFixtureFailure.closed }
            if p.revents & (events | Int16(POLLERR | POLLHUP)) != 0 { return }
        }
    }
    func read() throws -> Data {
        var result = Data(), buffer = [UInt8](repeating: 0, count: OwnedGuestResourceClaim.maxRequest+1)
        while true {
            try wait(Int16(POLLIN))
            guard !retired() else { throw OwnedFixtureFailure.retired }
            let n = buffer.withUnsafeMutableBytes { recv(fd, $0.baseAddress, $0.count, 0) }
            if n < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) { continue }
            guard n >= 0 else { throw OwnedFixtureFailure.system(errno) }
            if n == 0 { return result }
            guard n <= OwnedGuestResourceClaim.maxRequest-result.count else { throw OwnedFixtureFailure.invalidFrame }
            result.append(contentsOf: buffer.prefix(n))
        }
    }
    func write(_ frame: Data) throws {
        guard !frame.isEmpty, frame.count <= OwnedOriginAdmission.maxSessionBytes + 128 else { throw OwnedFixtureFailure.invalidFrame }
        try frame.withUnsafeBytes { buffer in
            var offset = 0
            while offset < buffer.count {
                try wait(Int16(POLLOUT))
                guard !retired() else { throw OwnedFixtureFailure.retired }
                let n = send(fd, buffer.baseAddress!.advanced(by: offset), buffer.count-offset, 0)
                if n < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) { continue }
                guard n > 0 else { throw OwnedFixtureFailure.closed }
                offset += n
            }
        }
        // The owning listener closes this exact connection before releasing
        // its single-active guard. Closing, not an earlier half-close, supplies
        // EOF so the next sequential guest request cannot race this lifecycle.
        guard !retired() else { throw OwnedFixtureFailure.retired }
    }
}
