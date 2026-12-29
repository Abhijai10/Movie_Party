import Foundation
import CryptoKit
import Virtualization
import Darwin

enum InventoryVZError: Error { case unreviewed, input, declaration }

private struct ExactInventoryFile {
    let name: String
    let bytes: UInt64
    let sha256: String
    let inode: UInt64
    let writable: Bool
}
private struct ExactInventoryProfile {
    let root: String
    let raw: ExactInventoryFile
    let seed: ExactInventoryFile
    let efi: ExactInventoryFile
}
// Separately reviewed source derivative only; normal tracked source refuses.
private let exactInventoryProfile: ExactInventoryProfile? = nil
private let exactAuthorizedCloneParent: String? = nil

private func verifiedInventoryFile(root: URL, item: ExactInventoryFile) throws -> URL {
    guard item.bytes > 0, item.bytes <= 5 * 1024 * 1024 * 1024,
          item.bytes % 512 == 0, item.name.range(of: #"^[a-z0-9-]+(\.img|\.raw)?$"#,
                            options: .regularExpression) != nil else { throw InventoryVZError.input }
    let url = root.appendingPathComponent(item.name)
    var a = stat()
    let expectedMode: mode_t = item.writable ? 0o600 : 0o400
    guard lstat(url.path,&a)==0, (a.st_mode & S_IFMT)==S_IFREG,
          a.st_nlink==1, a.st_uid==getuid(), a.st_size>=0, UInt64(a.st_size)==item.bytes,
          UInt64(a.st_ino)==item.inode, (a.st_mode & 0o777)==expectedMode else { throw InventoryVZError.input }
    let fd=open(url.path,O_RDONLY|O_NOFOLLOW|O_CLOEXEC)
    guard fd>=0 else { throw InventoryVZError.input }
    defer { close(fd) }
    func same(_ b: stat) -> Bool {
        b.st_dev==a.st_dev && b.st_ino==a.st_ino && b.st_size==a.st_size &&
        b.st_nlink==a.st_nlink && b.st_mode==a.st_mode &&
        b.st_mtimespec.tv_sec==a.st_mtimespec.tv_sec && b.st_mtimespec.tv_nsec==a.st_mtimespec.tv_nsec &&
        b.st_ctimespec.tv_sec==a.st_ctimespec.tv_sec && b.st_ctimespec.tv_nsec==a.st_ctimespec.tv_nsec
    }
    var b=stat()
    guard fstat(fd,&b)==0,same(b) else { throw InventoryVZError.input }
    var h=SHA256(), remaining=item.bytes
    var buffer=[UInt8](repeating:0,count:1_048_576)
    while remaining>0 {
        let size=min(buffer.count,Int(remaining))
        let n=buffer.withUnsafeMutableBytes { read(fd,$0.baseAddress,size) }
        guard n>0 else { throw InventoryVZError.input }
        h.update(data:Data(buffer.prefix(n)));remaining-=UInt64(n)
    }
    var end=stat()
    guard h.finalize().map({ String(format:"%02x",$0) }).joined()==item.sha256,
          fstat(fd,&end)==0,same(end) else { throw InventoryVZError.input }
    return url
}

@available(macOS 15.2, *)
func makeVisibleNoNICConfiguration(output: FileHandle) throws -> VZVirtualMachineConfiguration {
    guard let pinned=exactInventoryProfile else { throw InventoryVZError.unreviewed }
    var pipe=stat()
    let flags=fcntl(output.fileDescriptor,F_GETFL)
    guard fstat(output.fileDescriptor,&pipe)==0,(pipe.st_mode&S_IFMT)==S_IFIFO,
          pipe.st_nlink==0,pipe.st_uid==getuid(),flags>=0,(flags&O_ACCMODE)==O_WRONLY
    else { throw InventoryVZError.input }
    let root=URL(fileURLWithPath:pinned.root,isDirectory:true)
    var info=stat()
    guard let parent=exactAuthorizedCloneParent, parent.hasPrefix("/"),
          root.deletingLastPathComponent().path==parent,
          root.standardizedFileURL.path==root.path,root.resolvingSymlinksInPath().path==root.path,
          lstat(root.path,&info)==0,(info.st_mode&S_IFMT)==S_IFDIR,info.st_uid==getuid(),
          (info.st_mode&0o777)==0o700 else { throw InventoryVZError.input }
    let names=try Set(FileManager.default.contentsOfDirectory(atPath:root.path))
    guard names==Set(["owned-root.raw","owned-visible-cidata.img","owned-efi-vars"]),
          pinned.raw.name=="owned-root.raw",pinned.raw.writable,pinned.raw.bytes==5*1024*1024*1024,
          pinned.seed.name=="owned-visible-cidata.img",!pinned.seed.writable,pinned.seed.bytes<=16*1024*1024,
          pinned.efi.name=="owned-efi-vars",pinned.efi.writable,pinned.efi.bytes<=16*1024*1024
    else { throw InventoryVZError.input }
    let raw=try verifiedInventoryFile(root:root,item:pinned.raw)
    let seed=try verifiedInventoryFile(root:root,item:pinned.seed)
    let efi=try verifiedInventoryFile(root:root,item:pinned.efi)
    let c=VZVirtualMachineConfiguration()
    c.platform=VZGenericPlatformConfiguration()
    c.cpuCount=2;c.memorySize=2*1024*1024*1024
    let boot=VZEFIBootLoader()
    // Exact previously verified EFI store copied into this private clone.
    boot.variableStore=VZEFIVariableStore(url:efi);c.bootLoader=boot
    let disk=try VZDiskImageStorageDeviceAttachment(url:raw,readOnly:false)
    let localSeed=try VZDiskImageStorageDeviceAttachment(url:seed,readOnly:true)
    c.storageDevices=[VZVirtioBlockDeviceConfiguration(attachment:disk),
                      VZVirtioBlockDeviceConfiguration(attachment:localSeed)]
    c.networkDevices=[];c.directorySharingDevices=[]
    // One guest-only fixed scanout, no physical screen/input devices.
    let graphics=VZVirtioGraphicsDeviceConfiguration()
    graphics.scanouts=[VZVirtioGraphicsScanoutConfiguration(widthInPixels:1024,heightInPixels:640)]
    c.graphicsDevices=[graphics]
    c.audioDevices=[];c.keyboards=[];c.pointingDevices=[];c.usbControllers=[]
    c.memoryBalloonDevices=[];c.socketDevices=[]
    c.entropyDevices=[VZVirtioEntropyDeviceConfiguration()]
    let serial=VZVirtioConsoleDeviceSerialPortConfiguration()
    serial.attachment=VZFileHandleSerialPortAttachment(fileHandleForReading:nil,fileHandleForWriting:output)
    c.serialPorts=[serial]
    guard c.cpuCount==2,c.memorySize==2*1024*1024*1024,c.networkDevices.isEmpty,
          c.directorySharingDevices.isEmpty,c.graphicsDevices.count==1,graphics.scanouts.count==1,
          graphics.scanouts[0].widthInPixels==1024,graphics.scanouts[0].heightInPixels==640,c.audioDevices.isEmpty,
          c.keyboards.isEmpty,c.pointingDevices.isEmpty,c.usbControllers.isEmpty,
          c.socketDevices.isEmpty,c.storageDevices.count==2,c.serialPorts.count==1,
          !disk.isReadOnly,localSeed.isReadOnly else { throw InventoryVZError.declaration }
    try c.validate()
    return c
}
