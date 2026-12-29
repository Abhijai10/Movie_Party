import Foundation

@main struct OwnedLoopbackFixtureTests {
    static let id = UUID(uuidString: "aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa")!
    static func now() -> UInt64 { DispatchTime.now().uptimeNanoseconds }
    static func session(generation: UInt64) throws -> OwnedOriginAdmission {
        let start = now(); return try .init(lease: id, generation: generation, start: start, deadline: start + 2_000_000_000)
    }
    static func request(_ resource: OwnedOriginResource, generation: UInt64, host: String? = nil) -> OwnedOriginRequest {
        .init(lease: id, generation: generation, resourceID: resource.rawValue, scheme: "https", host: host ?? resource.host,
              port: 443, path: resource.path, method: "GET", hasBody: false, hasForwardedHeaders: false)
    }
    static func pin(_ state: inout OwnedOriginAdmission, resource: OwnedOriginResource, generation: UInt64) throws -> OwnedConnectionTicket {
        let r = try state.admit(request(resource, generation: generation), now: now())
        return try state.pin(r, answers: [resource.address], now: now())
    }
    static func refuses(_ expected: OwnedAdmissionRefusal, _ run: () throws -> Void) {
        do { try run(); fatalError("expected \(expected)") }
        catch { precondition(error as? OwnedAdmissionRefusal == expected, "wrong refusal \(error)") }
    }
    static func runConnection(_ state: inout OwnedOriginAdmission, ticket: OwnedConnectionTicket, transport: OwnedLoopbackFixtureTransport) throws {
        var accepted: OwnedResponseEnvelope?
        try state.begin(ticket, now: now()) { exact in accepted = try transport.exchange(exact) }
        try state.complete(ticket, envelope: accepted!, now: now())
    }
    static func main() throws {
        let topology = try OwnedLoopbackTopology(Array(CommandLine.arguments.dropFirst()))
        let transport = OwnedLoopbackFixtureTransport(topology: topology)
        try transport.verifyIndependentDenial(topology.deny4)
        try transport.verifyIndependentDenial(topology.deny6)
        print("PASS actual independent OS deny IPv4/IPv6 owned canaries")
        var valid = try session(generation: 1)
        for resource in OwnedOriginResource.allCases {
            let connection = try pin(&valid, resource: resource, generation: 1)
            try runConnection(&valid, ticket: connection, transport: transport)
        }
        precondition(valid.isComplete && valid.acceptedBytes == OwnedOriginResource.allCases.reduce(0, { $0 + OwnedLoopbackTopology.body($1).count }))
        print("PASS actual exact IPv4 document and IPv6 asset, peer, EOF and fixed-body validation")
        refuses(.terminal) { _ = try valid.admit(request(.document, generation: 1), now: now()) }
        var authority = try session(generation: 2)
        refuses(.invalidAuthority) { _ = try authority.admit(request(.document, generation: 2, host: "127.0.0.1"), now: now()) }
        var resolution = try session(generation: 3)
        let r = try resolution.admit(request(.document, generation: 3), now: now())
        refuses(.wrongResolution) { _ = try resolution.pin(r, answers: [.document, .asset], now: now()) }
        var revoked = try session(generation: 4); let revokedTicket = try pin(&revoked, resource: .document, generation: 4)
        precondition(revoked.retire() == nil)
        refuses(.terminal) { try runConnection(&revoked, ticket: revokedTicket, transport: transport) }
        let start = now(); var expired = try OwnedOriginAdmission(lease: id, generation: 5, start: start, deadline: start + 2_000_000_000)
        let expiredTicket = try pin(&expired, resource: .document, generation: 5)
        refuses(.expired) { try expired.begin(expiredTicket, now: start + 2_000_000_000) { exact in _ = try transport.exchange(exact) } }
        print("PASS actual transport entry not reached for replay, unknown authority, mixed pin, revoke or expired grant")
        var redirect = try session(generation: 6); let redirectTicket = try pin(&redirect, resource: .document, generation: 6)
        refuses(.connectorFailed) { try runConnection(&redirect, ticket: redirectTicket, transport: transport) }
        precondition(redirect.acceptedBytes == 0 && redirect.retire() == redirectTicket && redirect.retire() == nil)
        print("PASS actual owned redirect frame refused, no second destination or body")
        var delayed = try session(generation: 7); let delayedTicket = try pin(&delayed, resource: .document, generation: 7)
        let before = now()
        // Distinguish the deliberately withheld response from unrelated fast
        // failure, with the real connector deadline and bounded wall time.
        refuses(.connectorFailed) { try runConnection(&delayed, ticket: delayedTicket, transport: transport) }
        let elapsed = now() - before
        precondition(elapsed >= 500_000_000 && elapsed < 1_300_000_000 && delayed.retire() == delayedTicket && delayed.acceptedBytes == 0)
        print("PASS actual partial/withheld response deadline, exact retirement, no retry")
        try transport.verifyIndependentDenial(topology.deny4)
        try transport.verifyIndependentDenial(topology.deny6)
        print("OWNED_LOOPBACK_CHILD_PASS positive=2 redirectRefused=1 deadlineRefused=1 deniedOS=4 external=0 dns=0 provider=0 guest=0")
    }
}
