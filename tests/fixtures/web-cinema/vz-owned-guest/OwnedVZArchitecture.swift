import Foundation
import Virtualization
import CryptoKit
import Darwin

enum OwnedVZError: Error {
    case unreviewedImage, invalidInput, invalidConfiguration
}

/// A real new boot profile must bind the signed and independently verified
/// vendor input plus exact raw derivation, seed and invocation-owned path.
/// No arbitrary URL/JSON/CLI argument selects an image or enables boot.
private struct ApprovedProfile {
    let scratchRoot: String
    let rawBytes: UInt64
    let rawSHA256: String
    let seedBytes: UInt64
    let seedSHA256: String
}
// NO boot authority yet. Only a later explicitly reviewed, exact profile
// with independently verified signature/derivation may replace this nil.
private let approvedProfile: ApprovedProfile? = nil

struct OwnedVZInputs {
    fileprivate let root: URL
    fileprivate let raw: URL
    fileprivate let seed: URL
    fileprivate let variables: URL

    /// Reject a symlink/hardlink, path outside approved root, nonregular
    /// file, incorrect length or digest. No hashing arbitrary user files:
    /// paths come solely from a pinned approved invocation path.
    private static func digest(_ url: URL, bytes: UInt64, sha: String) throws {
        var info = stat()
        guard lstat(url.path, &info) == 0,
              (info.st_mode & S_IFMT) == S_IFREG, info.st_nlink == 1,
              info.st_size >= 0, UInt64(info.st_size) == bytes,
              bytes <= 8 * 1024 * 1024 * 1024 else { throw OwnedVZError.invalidInput }
        let fd = open(url.path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC)
        guard fd >= 0 else { throw OwnedVZError.invalidInput }
        defer { close(fd) }
        var opened = stat()
        guard fstat(fd, &opened) == 0, opened.st_ino == info.st_ino,
              opened.st_dev == info.st_dev, opened.st_size == info.st_size,
              opened.st_nlink == info.st_nlink else { throw OwnedVZError.invalidInput }
        var h = SHA256()
        var remaining = bytes
        var buffer = [UInt8](repeating: 0, count: 1_048_576)
        while remaining > 0 {
            let chunk = min(buffer.count, Int(remaining))
            let n = buffer.withUnsafeMutableBytes { raw in read(fd, raw.baseAddress, chunk) }
            guard n > 0 else { throw OwnedVZError.invalidInput }
            h.update(data: Data(buffer.prefix(n)))
            remaining -= UInt64(n)
        }
        let result = h.finalize().map { String(format: "%02x", $0) }.joined()
        guard result == sha else { throw OwnedVZError.invalidInput }
        var after = stat()
        guard fstat(fd, &after) == 0, after.st_ino == opened.st_ino,
              after.st_size == opened.st_size, after.st_mtimespec.tv_sec == opened.st_mtimespec.tv_sec,
              after.st_mtimespec.tv_nsec == opened.st_mtimespec.tv_nsec else { throw OwnedVZError.invalidInput }
    }

    static func exactReviewedInputs() throws -> OwnedVZInputs {
        guard let profile = approvedProfile else { throw OwnedVZError.unreviewedImage }
        let root = URL(fileURLWithPath: profile.scratchRoot, isDirectory: true)
        guard root.path.hasPrefix("/Volumes/T7 Shield/dev-caches/"),
              root.standardizedFileURL.path == root.path,
              root.resolvingSymlinksInPath().path == root.path else { throw OwnedVZError.invalidInput }
        var st = stat()
        guard lstat(root.path, &st) == 0, (st.st_mode & S_IFMT) == S_IFDIR,
              st.st_uid == getuid(), (st.st_mode & 0o077) == 0 else { throw OwnedVZError.invalidInput }
        let raw = root.appendingPathComponent("owned-root.raw")
        let seed = root.appendingPathComponent("owned-cidata.img")
        let variables = root.appendingPathComponent("owned-efi-vars")
        guard profile.seedBytes > 0, profile.seedBytes % 512 == 0,
              profile.seedBytes <= 16 * 1024 * 1024,
              profile.rawBytes > 0, profile.rawBytes % 512 == 0,
              profile.rawBytes <= 8 * 1024 * 1024 * 1024 else { throw OwnedVZError.invalidInput }
        try digest(raw, bytes: profile.rawBytes, sha: profile.rawSHA256)
        try digest(seed, bytes: profile.seedBytes, sha: profile.seedSHA256)
        guard lstat(variables.path, &st) == -1, errno == ENOENT else { throw OwnedVZError.invalidInput }
        return OwnedVZInputs(root: root, raw: raw, seed: seed, variables: variables)
    }
}

/// No launch/entrypoint in this source target. Configuration can only be
/// constructed from a future separately immutable verified boot profile and
/// supplied serial *output* pipe. No host input, network, shared folders,
/// graphics, USB, sound, clipboard or other user data.
@available(macOS 15.2, *)
func makeOwnedNoNICConfiguration(output: FileHandle) throws -> VZVirtualMachineConfiguration {
    var pipe = stat()
    let outputFlags = fcntl(output.fileDescriptor, F_GETFL)
    guard fstat(output.fileDescriptor, &pipe) == 0,
          (pipe.st_mode & S_IFMT) == S_IFIFO, pipe.st_nlink == 0,
          pipe.st_uid == getuid(), outputFlags >= 0,
          (outputFlags & O_ACCMODE) == O_WRONLY else { throw OwnedVZError.invalidInput }
    let inputs = try OwnedVZInputs.exactReviewedInputs()
    let c = VZVirtualMachineConfiguration()
    c.platform = VZGenericPlatformConfiguration()
    c.cpuCount = 2
    c.memorySize = 2 * 1024 * 1024 * 1024
    let boot = VZEFIBootLoader()
    boot.variableStore = try VZEFIVariableStore(creatingVariableStoreAt: inputs.variables)
    c.bootLoader = boot
    // Exact disposable raw clone only; the signed vendor archive is never
    // mounted. The fixed, separately hashed cloud-init fixture is read-only.
    let disk = try VZDiskImageStorageDeviceAttachment(url: inputs.raw, readOnly: false)
    let seed = try VZDiskImageStorageDeviceAttachment(url: inputs.seed, readOnly: true)
    c.storageDevices = [VZVirtioBlockDeviceConfiguration(attachment: disk),
                        VZVirtioBlockDeviceConfiguration(attachment: seed)]
    c.networkDevices = []
    c.directorySharingDevices = []
    c.graphicsDevices = []
    c.audioDevices = []
    c.keyboards = []
    c.pointingDevices = []
    c.usbControllers = []
    c.memoryBalloonDevices = []
    c.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
    // Dedicated host-vsock endpoint only; not Ethernet/IP or a general
    // host proxy. One listener is installed on the exact VM device below.
    c.socketDevices = [VZVirtioSocketDeviceConfiguration()]
    let serial = VZVirtioConsoleDeviceSerialPortConfiguration()
    serial.attachment = VZFileHandleSerialPortAttachment(fileHandleForReading: nil, fileHandleForWriting: output)
    c.serialPorts = [serial]
    guard c.cpuCount == 2, c.memorySize == 2 * 1024 * 1024 * 1024,
          c.networkDevices.isEmpty, c.directorySharingDevices.isEmpty, c.graphicsDevices.isEmpty,
          c.audioDevices.isEmpty, c.keyboards.isEmpty, c.pointingDevices.isEmpty, c.usbControllers.isEmpty,
          c.socketDevices.count == 1, c.storageDevices.count == 2, c.serialPorts.count == 1,
          !disk.isReadOnly, seed.isReadOnly else { throw OwnedVZError.invalidConfiguration }
    try c.validate()
    return c
}

@available(macOS 15.2, *)
final class ExactVZResourceListener: NSObject, VZVirtioSocketListenerDelegate {
    private let lease = OneShotOwnedLease()
    private let ownerDevice: VZVirtioSocketDevice
    private let listener = VZVirtioSocketListener()
    private let worker = DispatchQueue(label: "mp.w4.owned.single-resource")
    private let lock = NSLock()
    private var connection: VZVirtioSocketConnection?
    private var result: ExchangeResult?
    init(device: VZVirtioSocketDevice) {
        self.ownerDevice = device
        super.init()
        listener.delegate = self
    }
    // Call only on this VM's documented queue, while still stopped and after
    // checking the actual declaration. No other port or host service.
    func install() {
        ownerDevice.setSocketListener(listener, forPort: OwnedResource.port)
    }
    func listener(_ listener: VZVirtioSocketListener, shouldAcceptNewConnection incoming: VZVirtioSocketConnection,
                  from socketDevice: VZVirtioSocketDevice) -> Bool {
        guard listener === self.listener, socketDevice === ownerDevice,
              incoming.fileDescriptor >= 0, lease.claim(port: incoming.destinationPort) else { return false }
        lock.lock()
        guard !lease.retired() else { lock.unlock(); return false }
        connection = incoming
        lock.unlock()
        worker.async { [self, incoming] in
            let result = exchangeOwnedResource(fd: incoming.fileDescriptor, retired: lease.retired)
            // No guest input is logged. Exact bounded result is diagnostic;
            // no claim of actual sandbox/renderer from a broker response.
            print("OWNED_VZ_RESOURCE_RESULT \(result)")
            lock.lock()
            connection = nil
            self.result = result
            lock.unlock()
            incoming.close()
        }
        return true
    }
    func observedOutcome() -> ExchangeResult? {
        lock.lock(); defer { lock.unlock() }; return result
    }
    // Called on the VM queue prior to stop. Interrupt the owned descriptor
    // without closing it underneath the worker; deadline bounds the join.
    func retire() {
        lease.retire()
        ownerDevice.removeSocketListener(forPort: OwnedResource.port)
        lock.lock()
        if let c = connection, c.fileDescriptor >= 0 { _ = shutdown(c.fileDescriptor, SHUT_RDWR) }
        lock.unlock()
    }
}
