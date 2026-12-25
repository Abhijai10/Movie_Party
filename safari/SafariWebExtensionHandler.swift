// Movie Party Safari bridge — the containing app's SafariWebExtensionHandler.
//
// Safari relays `browser.runtime.sendNativeMessage` only here: it starts no
// stdio native-messaging process and reads no host manifest. So this handler
// replays the exact frames the Chrome host would have carried — 4-byte
// little-endian length, then JSON — onto Movie Party's loopback listener,
// whose port it reads from the endpoint document Movie Party publishes while
// the companion is switched on.
//
// This bridge decides nothing and holds no key. The extension signs every
// message, and the app verifies every frame exactly as it does for Chrome; a
// hostile or buggy bridge is plumbing that cannot forge or alter a message.
// It reads one file (the endpoint document) and dials 127.0.0.1, nothing else.

import Foundation
import SafariServices

let extensionBundleIdentifier = "app.movieparty.safari.Extension"

func endpointURL() -> URL? {
    guard let home = ProcessInfo.processInfo.environment["HOME"] else { return nil }
    return URL(
        fileURLWithPath: home,
        isDirectory: true,
    ).appendingPathComponent("Library/Application Support")
        .appendingPathComponent("app.movieparty.desktop")
        .appendingPathComponent("companion-endpoint.json")
}

func loopbackPort() -> UInt16? {
    guard let url = endpointURL(),
          let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey]),
          values.isRegularFile == true, values.isSymbolicLink != true,
          let size = values.fileSize, size <= 1024,
          let file = try? FileHandle(forReadingFrom: url) else { return nil }
    defer { try? file.close() }
    guard let data = try? file.read(upToCount: 1025), data.count <= 1024 else { return nil }
    guard let object = try? JSONSerialization.jsonObject(with: data),
          let document = object as? [String: Any], Set(document.keys) == ["port", "protocol"],
          let port = document["port"] as? Int,
          port > 0, port <= UInt16.max,
          let protocolVersion = document["protocol"] as? Int,
          protocolVersion == 4 else { return nil }
    return UInt16(port)
}

/// One round-trip against Movie Party's loopback listener, in the wire format
/// `companion::encode_frame` writes: a little-endian u32 length, then JSON.
func relay(_ payload: Data) throws -> Data {
    guard !payload.isEmpty, payload.count <= 32 * 1024 else { throw BridgeError.refused }
    guard let port = loopbackPort() else {
        throw BridgeError.notListening
    }
    var framed = UInt32(payload.count).littleEndian
    let head = Data(bytes: &framed, count: 4)
    let stream = TCPConnection()
    try stream.connect(host: "127.0.0.1", port: Int(port))
    try stream.send(head)
    try stream.send(payload)
    let reply = try stream.receiveFramed(maximum: 32 * 1024)
    try stream.close()
    return reply
}

enum BridgeError: Error {
    case notListening
    case refused
}

/// A minimal blocking TCP client, kept explicit so the entitlement story stays
/// honest: outbound connections to localhost, nothing listening, nothing else.
final class TCPConnection {
    private var descriptor: Int32 = -1

    func connect(host: String, port: Int) throws {
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = UInt16(port).bigEndian
        guard inet_pton(AF_INET, host, &address.sin_addr) == 1 else {
            throw BridgeError.refused
        }
        descriptor = socket(AF_INET, SOCK_STREAM, 0)
        guard descriptor >= 0 else { throw BridgeError.refused }
        var timeout = timeval(tv_sec: 5, tv_usec: 0)
        var noSignal: Int32 = 1
        guard setsockopt(descriptor, SOL_SOCKET, SO_RCVTIMEO, &timeout,
                         socklen_t(MemoryLayout<timeval>.size)) == 0,
              setsockopt(descriptor, SOL_SOCKET, SO_SNDTIMEO, &timeout,
                         socklen_t(MemoryLayout<timeval>.size)) == 0,
              setsockopt(descriptor, SOL_SOCKET, SO_NOSIGPIPE, &noSignal,
                         socklen_t(MemoryLayout<Int32>.size)) == 0 else { throw BridgeError.refused }
        let connected = withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockaddrPointer in
                Darwin.connect(descriptor, sockaddrPointer, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard connected == 0 else {
            Darwin.close(descriptor)
            descriptor = -1
            throw BridgeError.refused
        }
    }

    func send(_ data: Data) throws {
        try data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) in
            var sent = 0
            while sent < data.count {
                let written = Darwin.write(descriptor, raw.baseAddress! + sent, data.count - sent)
                guard written > 0 else { throw BridgeError.refused }
                sent += written
            }
        }
    }

    /// Read exactly one length-prefixed reply, bounded like the app's own
    /// reader so a runaway peer cannot balloon memory.
    func receiveFramed(maximum: Int) throws -> Data {
        let header = try read(exactly: 4)
        let length = Int(header.withUnsafeBytes { $0.loadUnaligned(as: UInt32.self).littleEndian })
        guard length > 0, length <= maximum else { throw BridgeError.refused }
        return try read(exactly: length)
    }

    private func read(exactly count: Int) throws -> Data {
        var data = Data(capacity: count)
        var buffer = [UInt8](repeating: 0, count: count)
        while data.count < count {
            let chunk = Darwin.read(descriptor, &buffer, count - data.count)
            guard chunk > 0 else { throw BridgeError.refused }
            data.append(contentsOf: buffer[0..<chunk])
        }
        return data
    }

    func close() throws {
        if descriptor >= 0 {
            Darwin.close(descriptor)
            descriptor = -1
        }
    }

    deinit {
        if descriptor >= 0 {
            Darwin.close(descriptor)
        }
    }
}

/// The entry point Safari calls. One message in, one reply out, no state kept
/// between calls: pairing, sequences and the session key all live in the
/// extension's own storage, exactly as under Chrome.
final class SafariWebExtensionHandler: NSObject, NSExtensionRequestHandling {
    func beginRequest(with context: NSExtensionContext) {
        let item = context.inputItems.first as? NSExtensionItem
        let message = item?.userInfo?[SFExtensionMessageKey] as? [String: Any]
        let knownKinds = ["handshake", "identifyTab", "reportContent", "reportPlayback", "requestNavigation", "controlPlayback"]
        let kind = message?["kind"] as? String ?? ""
        let replyKind = knownKinds.contains(kind) ? kind : ""
        let reply: [String: Any]
        guard !replyKind.isEmpty, let message,
              let payload = try? JSONSerialization.data(withJSONObject: message) else {
            reply = ["kind": replyKind, "ok": false, "error": "MalformedFrame"]
            context.completeRequest(
                returningItems: [replyItem(reply)],
                completionHandler: nil,
            )
            return
        }
        do {
            let response = try relay(payload)
            let object = try JSONSerialization.jsonObject(with: response)
            reply = object as? [String: Any] ?? ["kind": replyKind, "ok": false, "error": "MalformedFrame"]
        } catch BridgeError.notListening {
            // Movie Party is off: the same words the Chrome path shows.
            reply = ["kind": replyKind, "ok": false, "error": "ExtensionMissing"]
        } catch {
            reply = ["kind": replyKind, "ok": false, "error": "ExtensionMissing"]
        }
        context.completeRequest(
            returningItems: [replyItem(reply)],
            completionHandler: nil,
        )
    }

    private func replyItem(_ reply: [String: Any]) -> NSExtensionItem {
        let item = NSExtensionItem()
        item.userInfo = [SFExtensionMessageKey: reply]
        return item
    }
}
