import Foundation
import Virtualization
import Darwin

private let exactInventoryBootApproved = false

// All collector state is protected by its NSLock.
private final class InventorySerial: @unchecked Sendable {
    private let lock=NSLock()
    private var bytes=Data(),overflow=false
    func append(_ d:Data) {
        lock.lock();defer{lock.unlock()}
        let remains=1_048_576-bytes.count
        if d.count>remains { overflow=true }
        bytes.append(d.prefix(remains))
    }
    func snapshot()->(Data,Bool) {
        lock.lock();defer{lock.unlock()};return(bytes,overflow)
    }
}

@available(macOS 15.2,*)
private final class InventoryDelegate:NSObject,VZVirtualMachineDelegate {
    private let lock=NSLock(),done=DispatchSemaphore(value:0)
    private var started=false,finished=false,clean=false,forced=false
    func running(){lock.lock();started=true;lock.unlock()}
    func force(){lock.lock();forced=true;lock.unlock()}
    func finish(_ value:Bool){
        lock.lock()
        guard !finished else{lock.unlock();return}
        finished=true;clean=value;lock.unlock();done.signal()
    }
    func waitBrief()->Bool{done.wait(timeout:.now() + .milliseconds(100)) == .success}
    func result()->(Bool,Bool){
        lock.lock();defer{lock.unlock()};return(started,started && finished && clean && !forced)
    }
    func guestDidStop(_ virtualMachine:VZVirtualMachine){finish(true)}
    func virtualMachine(_ virtualMachine:VZVirtualMachine,didStopWithError error:Error){
        let e=error as NSError
        print("OWNED_DRM_DIAG_VZ_ERROR domain=\(e.domain) code=\(e.code)")
        finish(false)
    }
}

@available(macOS 15.2,*)
@main struct OwnedInventoryBoot {
    static func main(){
        guard exactInventoryBootApproved && CommandLine.arguments.dropFirst()==["--reviewed-owned-drm-diagnostic"] else {
            print("OWNED_DRM_DIAG_REFUSED unreviewed");exit(2)
        }
        let pipe=Pipe(),collector=InventorySerial(),reader=DispatchGroup()
        var readerStarted=false
        do {
            guard VZVirtualMachine.isSupported else{throw InventoryVZError.declaration}
            let c=try makeVisibleNoNICConfiguration(output:pipe.fileHandleForWriting)
            let q=DispatchQueue(label:"mp.w4.owned.inventory.vm")
            let delegate=InventoryDelegate()
            let vm=VZVirtualMachine(configuration:c,queue:q)
            try q.sync {
                guard vm.socketDevices.isEmpty,vm.networkDevices.isEmpty,
                      vm.graphicsDevices.count==1,vm.graphicsDevices[0].displays.count==1,
                      vm.graphicsDevices[0].displays[0].sizeInPixels==CGSize(width:1024,height:640)
                else{throw InventoryVZError.declaration}
                vm.delegate=delegate
            }
            reader.enter();readerStarted=true
            DispatchQueue.global().async{
                while true{
                    let d=pipe.fileHandleForReading.availableData
                    if d.isEmpty{break}
                    collector.append(d)
                }
                reader.leave()
            }
            q.async {
                vm.start{ result in
                    switch result{
                    case .success:
                        delegate.running();print("OWNED_DRM_DIAG_VZ_START_OK")
                    case .failure(let error):
                        let e=error as NSError
                        print("OWNED_DRM_DIAG_VZ_START_REFUSED domain=\(e.domain) code=\(e.code)")
                        delegate.finish(false)
                    }
                }
            }
            let deadline=DispatchTime.now() + .seconds(210)
            var stopped=false
            while DispatchTime.now()<deadline && !collector.snapshot().1 {
                if delegate.waitBrief(){stopped=true;break}
            }
            if !stopped {
                delegate.force();print("OWNED_DRM_DIAG_STOP_BOUNDARY")
                q.async{if vm.canStop{vm.stop{_ in delegate.finish(false)}}}
                let limit=DispatchTime.now() + .seconds(8)
                while DispatchTime.now()<limit {
                    if delegate.waitBrief(){stopped=true;break}
                }
            }
            try pipe.fileHandleForWriting.close()
            let drained=reader.wait(timeout:.now() + 3) == .success
            let (data,overflow)=collector.snapshot(),(started,clean)=delegate.result()
            fflush(stdout)
            var framed=data;framed.append(0x0a)
            FileHandle.standardOutput.write(framed)
            let cleanStop=stopped && drained && clean
            let bound=drained && !overflow
            print("OWNED_DRM_DIAG_VZ_RESULT started=\(started) cleanStop=\(cleanStop) serialBound=\(bound)")
            // Guest inventory/solver result is parsed separately from exact
            // serial; this helper only states physical VM lifecycle.
            exit(started && cleanStop && bound ? 0 : 3)
        } catch {
            let e=error as NSError
            print("OWNED_DRM_DIAG_REFUSED domain=\(e.domain) code=\(e.code)")
            try? pipe.fileHandleForWriting.close()
            if readerStarted{_ = reader.wait(timeout:.now() + 3)}
            exit(4)
        }
    }
}
