import Foundation
import Darwin

// Developer fixture only. No URL, hostname, IP, path, header, credentials,
// browser IPC, network proxy, command, file access or provider input.
enum OwnedResource {
    static let port: UInt32 = 45941
    static let request = Data("MPW4/1 owned-card-v1\n".utf8)
    static let body = Data("""
<!doctype html><meta charset="utf-8"><title>MPW4 owned fixture</title>
<style>body{margin:0;display:grid;place-items:center;height:100vh;background:#162039;color:white;font:24px sans-serif}main{padding:32px;background:#452e73;border-radius:12px}</style>
<main id="owned">MPW4-OWNED-RESOURCE-V1</main>
""".utf8)
    static let response = Data("MPW4/1 200 \(body.count)\n".utf8) + body
    static let maxRequest = 32
    static let deadlineMs: UInt64 = 1000

    // A valid prefix is not authority. Require EOF after the exact complete
    // request, ruling out trailing bytes, pipelining or forwarded protocols.
    static func reply(_ data: Data, eof: Bool) -> Data? {
        guard eof, data.count <= maxRequest, data == request else { return nil }
        return response
    }
}

enum ExchangeResult: Equatable {
    case delivered, refused, deadline, retired, transportFailure
}

/// One connection, an absolute monotonic deadline across both directions.
/// Uses only a descriptor already owned by the caller; never opens a socket,
/// resolves a hostname, touches disk or closes a descriptor it does not own.
func exchangeOwnedResource(
    fd: Int32,
    retired: () -> Bool,
    deadlineMs: UInt64 = OwnedResource.deadlineMs
) -> ExchangeResult {
    guard fd >= 0, deadlineMs > 0, deadlineMs <= OwnedResource.deadlineMs else { return .refused }
    let deadline = DispatchTime.now().uptimeNanoseconds + deadlineMs * 1_000_000
    let flags = fcntl(fd, F_GETFL)
    guard flags != -1, fcntl(fd, F_SETFL, flags | O_NONBLOCK) != -1 else {
        return .transportFailure
    }
    var one: Int32 = 1
    guard setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size)) == 0 else {
        return .transportFailure
    }
    enum Wait { case ready, expired, retired, broken }
    func wait(_ events: Int16) -> Wait {
        while true {
            if retired() { return .retired }
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { return .expired }
            let ms = Int32(min(UInt64(50), max(UInt64(1), (deadline - now + 999_999) / 1_000_000)))
            var p = pollfd(fd: fd, events: events, revents: 0)
            let rc = poll(&p, 1, ms)
            if rc < 0 {
                if errno == EINTR { continue }
                return .broken
            }
            if rc == 0 { continue }
            if (p.revents & Int16(POLLERR | POLLNVAL)) != 0 { return .broken }
            if (p.revents & (events | Int16(POLLHUP))) != 0 { return .ready }
        }
    }
    func failure(_ wait: Wait) -> ExchangeResult {
        switch wait {
        case .expired: return .deadline
        case .retired: return .retired
        default: return .transportFailure
        }
    }
    var data = Data()
    var bytes = [UInt8](repeating: 0, count: OwnedResource.maxRequest + 1)
    while true {
        let waiting = wait(Int16(POLLIN))
        guard waiting == .ready else { return failure(waiting) }
        let count = bytes.withUnsafeMutableBytes { raw in
            recv(fd, raw.baseAddress, raw.count, 0)
        }
        if count < 0 {
            if errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK { continue }
            return .transportFailure
        }
        if count == 0 { break }
        guard count <= OwnedResource.maxRequest - data.count else { return .refused }
        data.append(contentsOf: bytes.prefix(count))
        guard OwnedResource.request.starts(with: data) else { return .refused }
    }
    guard !retired(), let response = OwnedResource.reply(data, eof: true) else {
        return retired() ? .retired : .refused
    }
    return response.withUnsafeBytes { raw in
        var offset = 0
        while offset < raw.count {
            let waiting = wait(Int16(POLLOUT))
            guard waiting == .ready else { return failure(waiting) }
            guard !retired(), let base = raw.baseAddress else { return .retired }
            let sent = send(fd, base.advanced(by: offset), raw.count - offset, 0)
            if sent < 0 {
                if errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK { continue }
                return .transportFailure
            }
            guard sent > 0 else { return .transportFailure }
            offset += sent
        }
        return .delivered
    }
}

/// One exact request per helper lifetime. Denied/bad/abandoned attempts never
/// obtain retries, extra connections or a second grant.
final class OneShotOwnedLease {
    private let lock = NSLock()
    private var attempted = false
    private var isRetired = false
    func claim(port: UInt32) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard !attempted, !isRetired, port == OwnedResource.port else { return false }
        attempted = true
        return true
    }
    func retired() -> Bool {
        lock.lock(); defer { lock.unlock() }
        return isRetired
    }
    func retire() {
        lock.lock(); isRetired = true; lock.unlock()
    }
}
