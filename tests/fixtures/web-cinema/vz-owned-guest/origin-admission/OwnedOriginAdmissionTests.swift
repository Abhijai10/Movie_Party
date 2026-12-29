import Foundation

@main struct OwnedOriginAdmissionTests {
    static let id = UUID(uuidString: "aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa")!
    static let foreignID = UUID(uuidString: "bbbbbbbb-bbbb-4bbb-bbbb-bbbbbbbbbbbb")!
    static func session() throws -> OwnedOriginAdmission {
        try OwnedOriginAdmission(lease: id, generation: 7, start: 100, deadline: 200)
    }
    static func request(_ resource: OwnedOriginResource = .document, lease: UUID = id,
                        generation: UInt64 = 7, resourceID: String? = nil,
                        scheme: String = "https", host: String? = nil, port: UInt16 = 443,
                        path: String? = nil, method: String = "GET", body: Bool = false,
                        headers: Bool = false) -> OwnedOriginRequest {
        OwnedOriginRequest(lease: lease, generation: generation, resourceID: resourceID ?? resource.rawValue,
                           scheme: scheme, host: host ?? resource.host, port: port,
                           path: path ?? resource.path, method: method, hasBody: body,
                           hasForwardedHeaders: headers)
    }
    static func response(_ resource: OwnedOriginResource = .document, status: UInt16 = 200,
                         type: String? = nil, count: Int? = nil, redirect: Bool = false,
                         auth: Bool = false) -> OwnedResponseEnvelope {
        .init(status: status, contentType: type ?? resource.contentType, byteCount: count ?? resource.maxBytes,
              redirectPresent: redirect, authChallengePresent: auth)
    }
    static func refusal(_ expected: OwnedAdmissionRefusal, _ operation: () throws -> Void) {
        do { try operation(); fatalError("Expected \(expected) refusal") }
        catch { precondition(error as? OwnedAdmissionRefusal == expected, "Unexpected refusal \(error)") }
    }
    static func pin(_ state: inout OwnedOriginAdmission, _ resource: OwnedOriginResource = .document,
                    start: UInt64 = 101) throws -> OwnedConnectionTicket {
        let resolution = try state.admit(request(resource), now: start)
        return try state.pin(resolution, answers: [resource.address], now: start + 1)
    }
    static func main() throws {
        var groups = 0
        func pass(_ name: String) { groups += 1; print("PASS \(groups): \(name)") }
        refusal(.invalidLease) { _ = try OwnedOriginAdmission(lease: id, generation: 0, start: 100, deadline: 200) }
        refusal(.invalidLease) { _ = try OwnedOriginAdmission(lease: id, generation: 1, start: 100, deadline: 100) }
        refusal(.invalidLease) { _ = try OwnedOriginAdmission(lease: id, generation: 1, start: 0, deadline: UInt64.max) }
        refusal(.invalidLease) { _ = try OwnedOriginAdmission(lease: UUID(uuidString: "00000000-0000-0000-0000-000000000000")!, generation: 1, start: 100, deadline: 200) }
        pass("host-created nonzero generation and monotonic bounded lease")

        var good = try session(), calls: [OwnedConnectionTicket] = []
        for (index, resource) in OwnedOriginResource.allCases.enumerated() {
            let start = UInt64(110 + index * 10)
            let ticket = try pin(&good, resource, start: start)
            try good.begin(ticket, now: start + 2) { calls.append($0) }
            precondition(calls.last?.host == resource.host && calls.last?.port == 443 && calls.last?.destination == resource.address)
            try good.complete(ticket, envelope: response(resource), now: start + 3)
        }
        precondition(good.isComplete && !good.isRetired && calls.count == 2 && good.acceptedBytes == OwnedOriginAdmission.maxSessionBytes)
        refusal(.terminal) { _ = try good.admit(request(), now: 150) }
        precondition(good.retire() == nil)
        pass("two finite cross-origin owned fixture resources, exact pins and total cap, no reopening")

        for claim in [request(resourceID: "https://youtube.com/"), request(scheme: "http"),
                      request(host: "DOCUMENT.movie-party.invalid"), request(host: "document.movie-party.invalid."),
                      request(host: "document.movie-party.invalid@127.0.0.1"), request(host: "document.movie-party.invalid.evil.invalid"),
                      request(host: "127.0.0.1"), request(host: "[::1]"), request(port: 80),
                      request(path: "/owned/document.html?next=https://example.com"), request(path: "/owned/%64ocument.html"),
                      request(path: "/owned/../document.html"), request(path: "/owned/document.html#x"),
                      request(method: "CONNECT"), request(method: "POST"), request(body: true), request(headers: true)] {
            var denied = try session()
            refusal(.invalidAuthority) { _ = try denied.admit(claim, now: 101) }
            precondition(denied.isRetired && denied.retire() == nil)
        }
        pass("17 remote URL, noncanonical authority, path, header, body and method claims refused before resolution")

        var ownership = try session()
        refusal(.foreignLease) { _ = try ownership.admit(request(lease: foreignID), now: 101) }
        refusal(.foreignLease) { _ = try ownership.admit(request(generation: 6), now: 101) }
        precondition(!ownership.isRetired)
        let live = try ownership.admit(request(), now: 102)
        refusal(.wrongSequence) { _ = try ownership.admit(request(), now: 103) }
        precondition(ownership.isRetired && ownership.retire() == nil)
        refusal(.terminal) { _ = try ownership.pin(live, answers: [.document], now: 104) }
        var order = try session()
        refusal(.wrongSequence) { _ = try order.admit(request(.asset), now: 101) }
        pass("foreign token/generation cannot retire owner, duplicate/out-of-order fixture request fails closed")

        let ipv4Loopback = OwnedPackedAddress(family: .ipv4, bytes: [127,0,0,1], scopeID: 0)
        let ipv4Private = OwnedPackedAddress(family: .ipv4, bytes: [192,168,1,1], scopeID: 0)
        let ipv4LinkLocal = OwnedPackedAddress(family: .ipv4, bytes: [169,254,169,254], scopeID: 0)
        let ipv4Mapped = OwnedPackedAddress(family: .ipv6, bytes: [0,0,0,0,0,0,0,0,0,0,255,255,192,0,2,11], scopeID: 0)
        let ipv6Scoped = OwnedPackedAddress(family: .ipv6, bytes: OwnedPackedAddress.asset.bytes, scopeID: 3)
        let malformed = OwnedPackedAddress(family: .ipv4, bytes: [192,0,2], scopeID: 0)
        for answers in [[], [ipv4Loopback], [ipv4Private], [.document, ipv4LinkLocal], [.document, .asset],
                        [.document, .document], [ipv4Mapped], [ipv6Scoped], [malformed]] {
            var denied = try session(); let ticket = try denied.admit(request(), now: 101)
            refusal(.wrongResolution) { _ = try denied.pin(ticket, answers: answers, now: 102) }
            precondition(denied.isRetired && denied.retire() == nil)
        }
        pass("nine missing/mixed/duplicate/incorrect-family/malformed resolver answer sets refuse before sink")

        var newer = try OwnedOriginAdmission(lease: foreignID, generation: 8, start: 100, deadline: 200)
        var older = try session(); let oldTicket = try older.admit(request(), now: 101)
        _ = try newer.admit(request(lease: foreignID, generation: 8), now: 101)
        refusal(.staleTicket) { _ = try newer.pin(oldTicket, answers: [.document], now: 102) }
        precondition(newer.isRetired)
        var stale = try session(); let stalePin = try pin(&stale)
        precondition(stale.retire() == nil)
        var staleCalls = 0
        refusal(.terminal) { try stale.begin(stalePin, now: 103) { _ in staleCalls += 1 } }
        precondition(staleCalls == 0)
        pass("foreign resolution ticket and revoked pin cannot authorize sink")

        var expired = try session(); let expiredPin = try pin(&expired)
        var expiredCalls = 0
        refusal(.expired) { try expired.begin(expiredPin, now: 200) { _ in expiredCalls += 1 } }
        precondition(expiredCalls == 0 && expired.isRetired)
        var reverse = try session(); let reversePin = try pin(&reverse)
        refusal(.nonmonotonicClock) { try reverse.begin(reversePin, now: 101) { _ in expiredCalls += 1 } }
        precondition(expiredCalls == 0 && reverse.isRetired)
        pass("deadline or backward host clock after resolution refuses before sink")

        var twice = try session(); let twiceTicket = try pin(&twice)
        var twiceCalls = 0
        try twice.begin(twiceTicket, now: 103) { _ in twiceCalls += 1 }
        refusal(.staleTicket) { try twice.begin(twiceTicket, now: 104) { _ in twiceCalls += 1 } }
        precondition(twiceCalls == 1 && twice.isRetired && twice.retire() == twiceTicket && twice.retire() == nil)
        var fail = try session(); let failTicket = try pin(&fail)
        refusal(.connectorFailed) { try fail.begin(failTicket, now: 103) { _ in throw OwnedAdmissionRefusal.connectorFailed } }
        precondition(fail.isRetired && fail.retire() == failTicket && fail.retire() == nil)
        pass("consume before sink, no duplicate grant, exact failure close ticket only once")

        for invalid in [response(status: 301), response(status: 307), response(status: 401), response(status: 403),
                        response(redirect: true), response(auth: true), response(type: "application/octet-stream"),
                        response(count: 0), response(count: -1), response(count: 4097), response(count: Int.max)] {
            var denied = try session(); let connection = try pin(&denied)
            try denied.begin(connection, now: 103) { _ in }
            refusal(.invalidResponse) { try denied.complete(connection, envelope: invalid, now: 104) }
            precondition(denied.acceptedBytes == 0 && denied.isRetired && denied.retire() == connection && denied.retire() == nil)
        }
        pass("11 response redirect/auth/status/type/size refusals, no delivery or next destination")

        var active = try session(); let activeTicket = try pin(&active)
        try active.begin(activeTicket, now: 103) { _ in }
        precondition(active.retire() == activeTicket && active.retire() == nil)
        refusal(.terminal) { try active.complete(activeTicket, envelope: response(), now: 104) }
        var late = try session(); let lateTicket = try pin(&late)
        try late.begin(lateTicket, now: 103) { _ in }
        refusal(.expired) { try late.complete(lateTicket, envelope: response(), now: 200) }
        precondition(late.retire() == lateTicket && late.acceptedBytes == 0)
        pass("active revoke/deadline yields exact close ticket, late completion cannot deliver")
        print("OWNED_ORIGIN_ADMISSION_PURE_PASS groups=\(groups) sockets=0 dns=0 browser=0 providers=0")
        precondition(groups == 10)
    }
}
