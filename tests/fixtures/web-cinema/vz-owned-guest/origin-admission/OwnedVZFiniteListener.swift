import Foundation
import Virtualization
import Darwin

// Unbundled SDK-only source. No VM creation or endpoint installation until an
// exact separately reviewed host boot derivative supplies a profile. Only the
// one previous dedicated vsock port, one owned connection at a time.
@available(macOS 15.2, *)
final class OwnedVZFiniteListener: NSObject, VZVirtioSocketListenerDelegate {
    static let port: UInt32 = 45941
    private let owner: VZVirtioSocketDevice
    private let listener = VZVirtioSocketListener()
    private let worker = DispatchQueue(label: "mp.w4.owned.finite-vsock")
    private let lock = NSLock(), pending = DispatchGroup()
    private let transport: OwnedLoopbackFixtureTransport
    private var core: OwnedGuestResourceCore
    private var stopped = false, count = 0
    private var connection: VZVirtioSocketConnection?
    private var observed: [OwnedGuestWireOutcome] = []
    init(device: VZVirtioSocketDevice, profile: OwnedGuestLeaseProfile, topology: OwnedLoopbackTopology) {
        owner = device; core = .init(profile: profile); transport = .init(topology: topology)
        super.init(); listener.delegate = self
    }
    // Called solely on exact VM queue after actual no-NIC declaration/capability.
    func install() { owner.setSocketListener(listener, forPort: Self.port) }
    private func isStopped() -> Bool { lock.lock(); defer { lock.unlock() }; return stopped }
    func listener(_ listener: VZVirtioSocketListener, shouldAcceptNewConnection incoming: VZVirtioSocketConnection, from socketDevice: VZVirtioSocketDevice) -> Bool {
        guard listener === self.listener, socketDevice === owner,
              incoming.destinationPort == Self.port, incoming.fileDescriptor >= 0 else { return false }
        lock.lock()
        guard !stopped, connection == nil, count < OwnedGuestResourceCore.maxAttempts else { lock.unlock(); return false }
        count += 1; connection = incoming; pending.enter(); lock.unlock()
        worker.async { [self, incoming] in
            var outcome: OwnedGuestWireOutcome = .transportFailure
            do {
                let io = try OwnedGuestFrameIO(fd: incoming.fileDescriptor, retired: isStopped)
                let input = try io.read()
                let result = core.process(input, eof: true, now: { DispatchTime.now().uptimeNanoseconds }, retired: isStopped) { exact in
                    try transport.verifiedExchange(exact, scene: .guestRenderer, retired: isStopped)
                }
                outcome = result.0
                if let frame = result.1 { try io.write(frame) }
            } catch { outcome = .transportFailure }
            // Never close under another thread's active syscall. Retire may
            // interrupt solely this exact FD; worker closes before releasing.
            lock.lock(); incoming.close(); connection = nil; observed.append(outcome); lock.unlock()
            pending.leave()
        }
        return true
    }
    // Exact VM queue, on all terminal/error paths. No new accepted connection,
    // interrupt only current owned descriptor and wait for bounded worker join.
    func retire() {
        lock.lock(); stopped = true
        if let c = connection, c.fileDescriptor >= 0 { _ = shutdown(c.fileDescriptor, SHUT_RDWR) }
        lock.unlock(); owner.removeSocketListener(forPort: Self.port)
    }
    func result() -> (outcomes: [String], clean: Bool) {
        let joined = pending.wait(timeout: .now() + .seconds(2)) == .success
        lock.lock(); defer { lock.unlock() }
        return (observed.map(\.rawValue), joined && stopped && connection == nil && observed.count == count)
    }
}
