import Foundation
import Virtualization
import Darwin

// Separate review must pin exact raw clone/seed profile AND authorize this
// unbundled executable. Source-only builds cannot start a guest.
private let exactFirstBootApproved = false

private final class SerialEvidence {
    private let lock = NSLock()
    private var bytes = Data()
    private var exceeded = false
    func append(_ input: Data) {
        lock.lock(); defer { lock.unlock() }
        let remaining = 1_048_576 - bytes.count
        if input.count > remaining { exceeded = true }
        bytes.append(input.prefix(remaining))
    }
    func snapshot() -> (Data,Bool) {
        lock.lock(); defer { lock.unlock() }
        return (bytes,exceeded)
    }
}

@available(macOS 15.2, *)
private final class BootDelegate: NSObject, VZVirtualMachineDelegate {
    private let lock = NSLock()
    private let done = DispatchSemaphore(value: 0)
    private var started = false
    private var finished = false
    private var clean = false
    private var forced = false
    func markRunning() { lock.lock(); started = true; lock.unlock() }
    func markForced() { lock.lock(); forced = true; lock.unlock() }
    func finish(clean value: Bool) {
        lock.lock()
        guard !finished else { lock.unlock(); return }
        finished = true; clean = value; lock.unlock(); done.signal()
    }
    func waitBriefly() -> Bool { done.wait(timeout: .now() + .milliseconds(100)) == .success }
    func acceptedStop() -> Bool {
        lock.lock(); defer { lock.unlock() }
        return started && finished && clean && !forced
    }
    func guestDidStop(_ virtualMachine: VZVirtualMachine) { finish(clean: true) }
    func virtualMachine(_ virtualMachine: VZVirtualMachine, didStopWithError error: Error) {
        let e = error as NSError
        print("OWNED_VZ_RUNTIME_ERROR domain=\(e.domain) code=\(e.code)")
        finish(clean: false)
    }
}

@available(macOS 15.2, *)
@main struct OwnedFirstBoot {
    static func main() {
        guard exactFirstBootApproved && CommandLine.arguments.dropFirst() == ["--reviewed-owned-firstboot"] else {
            print("OWNED_VZ_FIRSTBOOT_REFUSED unreviewed")
            exit(2)
        }
        let pipe = Pipe()
        let serial = SerialEvidence()
        let readerDone = DispatchGroup()
        var didStartReader = false
        do {
            guard VZVirtualMachine.isSupported else { throw OwnedVZError.invalidConfiguration }
            let config = try makeOwnedNoNICConfiguration(output: pipe.fileHandleForWriting)
            // No input, graphics, NIC, filesystem share, host secrets or
            // physical peripherals; exact config checked by builder.
            let q = DispatchQueue(label: "mp.w4.owned.firstboot.vm")
            let delegate = BootDelegate()
            let machine = VZVirtualMachine(configuration: config, queue: q)
            let broker: ExactVZResourceListener = try q.sync {
                guard machine.socketDevices.count == 1,
                      let device = machine.socketDevices.first as? VZVirtioSocketDevice else {
                    throw OwnedVZError.invalidConfiguration
                }
                machine.delegate = delegate
                let listener = ExactVZResourceListener(device: device)
                listener.install()
                return listener
            }
            readerDone.enter(); didStartReader = true
            DispatchQueue.global().async {
                while true {
                    let data = pipe.fileHandleForReading.availableData
                    if data.isEmpty { break }
                    serial.append(data)
                }
                readerDone.leave()
            }
            q.async {
                machine.start { result in
                    switch result {
                    case .success:
                        delegate.markRunning()
                        print("OWNED_VZ_STOCK_START_OK")
                    case .failure(let error):
                        let e = error as NSError
                        print("OWNED_VZ_START_REFUSED domain=\(e.domain) code=\(e.code)")
                        delegate.finish(clean: false)
                    }
                }
            }
            let deadline = DispatchTime.now() + .seconds(150)
            var stopped = false
            while DispatchTime.now() < deadline && !serial.snapshot().1 {
                if delegate.waitBriefly() { stopped = true; break }
            }
            if !stopped {
                delegate.markForced()
                print("OWNED_VZ_STOP_BOUNDARY")
                q.async {
                    broker.retire()
                    if machine.canStop {
                        machine.stop { _ in delegate.finish(clean: false) }
                    }
                }
                let stopDeadline = DispatchTime.now() + .seconds(8)
                while DispatchTime.now() < stopDeadline {
                    if delegate.waitBriefly() { stopped = true; break }
                }
            }
            // Called only on this exact invocation-owned VM queue. No
            // access to any other native user VM or external provider.
            q.sync { broker.retire() }
            try pipe.fileHandleForWriting.close()
            let drained = readerDone.wait(timeout: .now() + 3) == .success
            let (data, overflow) = serial.snapshot()
            // Host status uses C stdout, while serial is written directly.
            // Flush and delimit the exact serial bytes so terminal reset
            // controls cannot join the next host marker on one line.
            fflush(stdout)
            FileHandle.standardOutput.write(OwnedBootEvidence.delimitedSerial(data))
            let result = OwnedBootEvidence.classify(serial: data,
                cleanStop: stopped && drained && delegate.acceptedStop(),
                resource: broker.observedOutcome(), overflow: overflow || !drained)
            print("\nOWNED_FIRSTBOOT_RESULT os=\(result.osBoot) selinux=\(result.selinux) nonrootUserns=\(result.userNamespace) guestResource=\(result.guestResource) hostResource=\(result.hostResource) complete=\(result.complete) cleanStop=\(result.cleanStop) serialBound=\(result.serialBound)")
            print("OWNED_FIRSTBOOT_ACCEPTED=\(result.accepted)")
            exit(result.accepted ? 0 : 3)
        } catch {
            let e = error as NSError
            print("OWNED_VZ_FIRSTBOOT_REFUSED domain=\(e.domain) code=\(e.code)")
            try? pipe.fileHandleForWriting.close()
            if didStartReader { _ = readerDone.wait(timeout: .now() + 3) }
            exit(4)
        }
    }
}
