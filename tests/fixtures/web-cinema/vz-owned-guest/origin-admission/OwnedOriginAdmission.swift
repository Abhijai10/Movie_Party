import Foundation

// Unbundled, offline W4 developer model. These names and addresses are reserved
// documentation fixtures, never real provider/network destinations. No resolver,
// socket, proxy, URL parser, browser, app entitlement, credentials or disk I/O.
// A future host must serialize this state with its independently owned connector;
// guest timestamps, DNS answers, connection identities and limits are untrusted.
struct OwnedPackedAddress: Equatable {
    enum Family { case ipv4, ipv6 }
    let family: Family
    let bytes: [UInt8]
    let scopeID: UInt32
    static let document = Self(family: .ipv4, bytes: [192, 0, 2, 11], scopeID: 0)
    static let asset = Self(family: .ipv6, bytes: [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x20], scopeID: 0)
}

enum OwnedOriginResource: String, CaseIterable {
    case document = "owned-document-v1"
    case asset = "owned-asset-v1"
    var host: String {
        switch self {
        case .document: return "document.movie-party.invalid"
        case .asset: return "assets.movie-party.invalid"
        }
    }
    var path: String {
        switch self {
        case .document: return "/owned/document.html"
        case .asset: return "/owned/card.png"
        }
    }
    var address: OwnedPackedAddress {
        switch self {
        case .document: return .document
        case .asset: return .asset
        }
    }
    var contentType: String {
        switch self {
        case .document: return "text/html; charset=utf-8"
        case .asset: return "image/png"
        }
    }
    var maxBytes: Int {
        switch self {
        case .document: return 4096
        case .asset: return 16384
        }
    }
}

struct OwnedOriginRequest {
    let lease: UUID
    let generation: UInt64
    let resourceID: String
    let scheme: String
    let host: String
    let port: UInt16
    let path: String
    let method: String
    let hasBody: Bool
    let hasForwardedHeaders: Bool
}

struct OwnedResolutionTicket: Equatable {
    fileprivate let lease: UUID
    fileprivate let generation: UInt64
    let resource: OwnedOriginResource
}

struct OwnedConnectionTicket: Equatable {
    fileprivate let resolution: OwnedResolutionTicket
    let destination: OwnedPackedAddress
    var resource: OwnedOriginResource { resolution.resource }
    var host: String { resource.host }
    var port: UInt16 { 443 }
}

struct OwnedResponseEnvelope {
    let status: UInt16
    let contentType: String
    let byteCount: Int
    let redirectPresent: Bool
    let authChallengePresent: Bool
}

enum OwnedAdmissionRefusal: Error, Equatable {
    case invalidLease, foreignLease, expired, nonmonotonicClock, terminal
    case invalidAuthority, wrongSequence, staleTicket, wrongResolution
    case connectorFailed, invalidResponse
}

/// One developer lease, two finite ordered resources at most; no retries or
/// fallback. An authenticated request/pin/response failure retires that entire
/// fixture lease. Foreign leases cannot retire the current lease. A real host
/// still has to bound wire frames, independently resolve/pin actual destinations,
/// verify TLS/peer identity, recheck the lease immediately before connect, bound
/// I/O, and close the exact owned socket on revocation. This model does no I/O.
struct OwnedOriginAdmission {
    private enum Phase: Equatable {
        case idle, resolving(OwnedResolutionTicket), connecting(OwnedConnectionTicket)
        case active(OwnedConnectionTicket), complete, retired
    }
    private let lease: UUID
    private let generation: UInt64
    private let deadline: UInt64
    private var lastNow: UInt64
    private var phase: Phase = .idle
    private var next = 0
    private var activeToClose: OwnedConnectionTicket?
    private(set) var acceptedBytes = 0
    static let maxLeaseNanoseconds: UInt64 = 5_000_000_000
    static let maxSessionBytes = 4096 + 16384

    init(lease: UUID, generation: UInt64, start: UInt64, deadline: UInt64) throws {
        guard lease.uuidString != "00000000-0000-0000-0000-000000000000", generation > 0,
              deadline > start, deadline - start <= Self.maxLeaseNanoseconds else {
            throw OwnedAdmissionRefusal.invalidLease
        }
        self.lease = lease
        self.generation = generation
        self.deadline = deadline
        self.lastNow = start
    }

    var isRetired: Bool { phase == .retired }
    var isComplete: Bool { phase == .complete }

    /// Caller closes each returned exact owned connection once, before any
    /// further processing. Pending resolution/pins and new requests are retired.
    mutating func retire() -> OwnedConnectionTicket? {
        makeTerminal()
        defer { activeToClose = nil }
        return activeToClose
    }

    private mutating func makeTerminal() {
        if case .active(let ticket) = phase { activeToClose = ticket }
        phase = .retired
    }

    private mutating func refuse(_ refusal: OwnedAdmissionRefusal) throws -> Never {
        makeTerminal()
        throw refusal
    }

    private mutating func checkTime(_ now: UInt64) throws {
        guard phase != .retired, phase != .complete else { throw OwnedAdmissionRefusal.terminal }
        guard now >= lastNow else { try refuse(.nonmonotonicClock) }
        guard now < deadline else { try refuse(.expired) }
        lastNow = now
    }

    /// No caller-supplied URL becomes a destination. Request claims must be
    /// exact canonical literals, and only the returned enum may reach resolution.
    mutating func admit(_ request: OwnedOriginRequest, now: UInt64) throws -> OwnedResolutionTicket {
        guard request.lease == lease, request.generation == generation else {
            throw OwnedAdmissionRefusal.foreignLease
        }
        try checkTime(now)
        guard phase == .idle, next < OwnedOriginResource.allCases.count else { try refuse(.wrongSequence) }
        guard let resource = OwnedOriginResource(rawValue: request.resourceID),
              request.scheme == "https", request.host == resource.host, request.port == 443,
              request.path == resource.path, request.method == "GET", !request.hasBody,
              !request.hasForwardedHeaders else { try refuse(.invalidAuthority) }
        guard resource == OwnedOriginResource.allCases[next] else { try refuse(.wrongSequence) }
        let ticket = OwnedResolutionTicket(lease: lease, generation: generation, resource: resource)
        phase = .resolving(ticket)
        return ticket
    }

    /// Resolution evidence is supplied by the host fixture, not parsed out of
    /// guest input. We expect precisely one exact packed address per fixture;
    /// mixed answers, private/link-local/mapped aliases, scope IDs, malformed or
    /// duplicate answers all refuse. No generic public-IP claim is made.
    mutating func pin(_ ticket: OwnedResolutionTicket, answers: [OwnedPackedAddress], now: UInt64) throws -> OwnedConnectionTicket {
        try checkTime(now)
        guard phase == .resolving(ticket) else { try refuse(.staleTicket) }
        guard answers == [ticket.resource.address] else { try refuse(.wrongResolution) }
        let connection = OwnedConnectionTicket(resolution: ticket, destination: ticket.resource.address)
        phase = .connecting(connection)
        return connection
    }

    /// Offline admission sink only in this fixture. The finite target is derived
    /// from the current pinned ticket, not the guest request. Consume before
    /// the sink is called; a failed or repeated initiation has no retry.
    mutating func begin(_ ticket: OwnedConnectionTicket, now: UInt64, fixtureSink: (OwnedConnectionTicket) throws -> Void) throws {
        try checkTime(now)
        guard phase == .connecting(ticket) else { try refuse(.staleTicket) }
        phase = .active(ticket)
        do { try fixtureSink(ticket) } catch { try refuse(.connectorFailed) }
    }

    /// In the later owned fixture transport, entire bounded response and EOF
    /// must be validated before delivery. A redirect/auth challenge never grants
    /// another request or a destination, even on a nominal 200 response.
    mutating func complete(_ ticket: OwnedConnectionTicket, envelope: OwnedResponseEnvelope, now: UInt64) throws {
        try checkTime(now)
        guard phase == .active(ticket) else { try refuse(.staleTicket) }
        guard envelope.status == 200,
              envelope.contentType == ticket.resource.contentType,
              envelope.byteCount > 0, envelope.byteCount <= ticket.resource.maxBytes,
              envelope.byteCount <= Self.maxSessionBytes - acceptedBytes,
              !envelope.redirectPresent, !envelope.authChallengePresent else { try refuse(.invalidResponse) }
        // Actual connector must already have reached EOF and closed this exact
        // socket before supplying this envelope; no additional grant remains.
        acceptedBytes += envelope.byteCount
        next += 1
        phase = next == OwnedOriginResource.allCases.count ? .complete : .idle
    }
}
