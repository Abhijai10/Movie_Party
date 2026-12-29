import Foundation
import Darwin

final class ResultBox {
    private let lock = NSLock()
    private var stored: ExchangeResult?
    func set(_ x: ExchangeResult) { lock.lock(); stored = x; lock.unlock() }
    func get() -> ExchangeResult? { lock.lock(); defer { lock.unlock() }; return stored }
}

@main struct OwnedResourceBrokerTests {
    static func scenario(
        chunks: [Data],
        eof: Bool,
        milliseconds: UInt64 = 150
    ) -> (ExchangeResult?, Data) {
        var sockets: [Int32] = [-1, -1]
        precondition(socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets) == 0)
        let server = sockets[0], client = sockets[1]
        var time = timeval(tv_sec: 1, tv_usec: 0)
        precondition(setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &time, socklen_t(MemoryLayout<timeval>.size)) == 0)
        var one: Int32 = 1
        precondition(setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size)) == 0)
        let result = ResultBox()
        let task = DispatchGroup()
        task.enter()
        DispatchQueue.global().async {
            result.set(exchangeOwnedResource(fd: server, retired: { false }, deadlineMs: milliseconds))
            close(server)
            task.leave()
        }
        for chunk in chunks {
            _ = chunk.withUnsafeBytes { send(client, $0.baseAddress, $0.count, 0) }
            usleep(1_000)
        }
        if eof { _ = shutdown(client, SHUT_WR) }
        var response = Data(), buffer = [UInt8](repeating: 0, count: 1024)
        while true {
            let n = buffer.withUnsafeMutableBytes { recv(client, $0.baseAddress, $0.count, 0) }
            if n <= 0 { break }
            response.append(contentsOf: buffer.prefix(n))
            precondition(response.count <= OwnedResource.response.count)
        }
        close(client)
        precondition(task.wait(timeout: .now() + 1) == .success)
        return (result.get(), response)
    }

    static func main() {
        precondition(OwnedResource.reply(OwnedResource.request, eof: false) == nil)
        precondition(OwnedResource.reply(OwnedResource.request, eof: true) == OwnedResource.response)
        for x in ["https://invalid.example/", "owned-card-v1", "MPW4/1 owned-card-v2\n",
                  "MPW4/1 owned-card-v1\nGET /", "MPW4/1 owned-card-v1\r\n"] {
            precondition(OwnedResource.reply(Data(x.utf8), eof: true) == nil)
        }
        print("PASS exact resource ID plus EOF; no URL, trailing bytes or protocol")

        let valid = scenario(chunks: [OwnedResource.request.prefix(6), OwnedResource.request.dropFirst(6)], eof: true)
        precondition(valid.0 == .delivered && valid.1 == OwnedResource.response)
        print("PASS actual local socketpair fragmented request, exact fixed bytes")

        let extra = scenario(chunks: [OwnedResource.request + Data("X".utf8)], eof: true)
        precondition(extra.0 == .refused && extra.1.isEmpty)
        let bad = scenario(chunks: [Data("http://127.0.0.1/".utf8)], eof: true)
        precondition(bad.0 == .refused && bad.1.isEmpty)
        let oversize = scenario(chunks: [Data(repeating: 65, count: 100)], eof: true)
        precondition(oversize.0 == .refused && oversize.1.isEmpty)
        print("PASS actual invalid, private-looking URL, trailing and overlong input never served")

        let timeout = scenario(chunks: [OwnedResource.request], eof: false, milliseconds: 80)
        precondition(timeout.0 == .deadline && timeout.1.isEmpty)
        print("PASS absolute deadline; valid prefix without EOF is never accepted")

        let lease = OneShotOwnedLease()
        precondition(!lease.claim(port: OwnedResource.port + 1))
        precondition(lease.claim(port: OwnedResource.port))
        precondition(!lease.claim(port: OwnedResource.port))
        lease.retire()
        precondition(lease.retired() && !lease.claim(port: OwnedResource.port))
        print("PASS one fixed vsock resource lease and no reopening")
    }
}
