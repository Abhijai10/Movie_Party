import Foundation
import Virtualization
import Darwin

// The tracked developer helper cannot run a VM. A separately reviewed exact
// derivative pins only the private COW/seed/EFI and three fixture-only UUIDs.
private let exactOriginBootLease: OwnedGuestLeaseProfile? = nil
private let exactOriginBootApproved = false

private final class OriginSerial {
    private let lock=NSLock();private var bytes=Data(),overflow=false
    func append(_ d:Data) {
        lock.lock();defer{lock.unlock()}
        let remains=1_048_576-bytes.count
        if d.count>remains {overflow=true}
        bytes.append(d.prefix(remains))
    }
    func snapshot()->(Data,Bool) {lock.lock();defer{lock.unlock()};return(bytes,overflow)}
}

@available(macOS 15.2, *)
private final class OriginDelegate:NSObject,VZVirtualMachineDelegate {
    private let lock=NSLock(),done=DispatchSemaphore(value:0)
    private var started=false,finished=false,clean=false,forced=false
    func running(){lock.lock();started=true;lock.unlock()}
    func force(){lock.lock();forced=true;lock.unlock()}
    func finish(_ value:Bool){
        lock.lock();guard !finished else{lock.unlock();return}
        finished=true;clean=value;lock.unlock();done.signal()
    }
    func waitBrief()->Bool{done.wait(timeout:.now() + .milliseconds(100)) == .success}
    func result()->(Bool,Bool){lock.lock();defer{lock.unlock()};return(started,started && finished && clean && !forced)}
    func guestDidStop(_ virtualMachine:VZVirtualMachine){finish(true)}
    func virtualMachine(_ virtualMachine:VZVirtualMachine,didStopWithError error:Error){
        let e=error as NSError;print("OWNED_ORIGIN_VZ_ERROR domain=\(e.domain) code=\(e.code)");finish(false)
    }
}

@available(macOS 15.2, *)
@main struct OwnedOriginBoot {
    static func main(){
        let args=Array(CommandLine.arguments.dropFirst())
        guard exactOriginBootApproved,let profile=exactOriginBootLease,args.first=="--reviewed-owned-origin-vz" else {
            print("OWNED_ORIGIN_VZ_REFUSED unreviewed");exit(2)
        }
        let pipe=Pipe(),collector=OriginSerial(),reader=DispatchGroup()
        var readerStarted=false
        do {
            let topology=try OwnedLoopbackTopology(["--reviewed-owned-loopback"]+args.dropFirst())
            let transport=OwnedLoopbackFixtureTransport(topology:topology)
            // Actual OS-level denied own canary dials, not profile assertions.
            try transport.verifyIndependentDenial(topology.deny4);try transport.verifyIndependentDenial(topology.deny6)
            print("OWNED_ORIGIN_OS_CANARIES_BEFORE_DENIED")
            guard VZVirtualMachine.isSupported else{throw OriginVZError.declaration}
            let c=try makeOriginNoNICConfiguration(output:pipe.fileHandleForWriting)
            let q=DispatchQueue(label:"mp.w4.owned.origin.vm"),delegate=OriginDelegate()
            let vm=VZVirtualMachine(configuration:c,queue:q)
            let broker:OwnedVZFiniteListener=try q.sync {
                guard vm.socketDevices.count==1,let device=vm.socketDevices.first as? VZVirtioSocketDevice else{throw OriginVZError.declaration}
                vm.delegate=delegate
                let b=OwnedVZFiniteListener(device:device,profile:profile,topology:topology);b.install();return b
            }
            reader.enter();readerStarted=true
            DispatchQueue.global().async{
                while true{let d=pipe.fileHandleForReading.availableData;if d.isEmpty{break};collector.append(d)}
                reader.leave()
            }
            q.async {
                vm.start{result in
                    switch result{
                    case .success:delegate.running();print("OWNED_ORIGIN_VZ_START_OK")
                    case .failure(let error):let e=error as NSError;print("OWNED_ORIGIN_VZ_START_REFUSED domain=\(e.domain) code=\(e.code)");delegate.finish(false)
                    }
                }
            }
            let deadline=DispatchTime.now() + .seconds(240)
            var stopped=false
            while DispatchTime.now()<deadline && !collector.snapshot().1 {if delegate.waitBrief(){stopped=true;break}}
            if !stopped {
                delegate.force();print("OWNED_ORIGIN_VZ_STOP_BOUNDARY")
                q.async{broker.retire();if vm.canStop{vm.stop{_ in delegate.finish(false)}}}
                let limit=DispatchTime.now() + .seconds(8)
                while DispatchTime.now()<limit {if delegate.waitBrief(){stopped=true;break}}
            }
            q.sync{broker.retire()}
            let network=broker.result()
            try pipe.fileHandleForWriting.close()
            let drained=reader.wait(timeout:.now() + 3) == .success
            let(data,overflow)=collector.snapshot(),(started,clean)=delegate.result()
            fflush(stdout);var framed=data;framed.append(10);FileHandle.standardOutput.write(framed)
            let cleanStop=stopped && drained && clean,bound=drained && !overflow
            let wanted=["malformed","malformed","foreign","revoked","expired","document","asset","replay"]
            print("OWNED_ORIGIN_BROKER_RESULT outcomes=\(network.outcomes.joined(separator:",")) clean=\(network.clean)")
            try transport.verifyIndependentDenial(topology.deny4);try transport.verifyIndependentDenial(topology.deny6)
            print("OWNED_ORIGIN_OS_CANARIES_AFTER_DENIED")
            print("OWNED_ORIGIN_VZ_RESULT started=\(started) cleanStop=\(cleanStop) serialBound=\(bound)")
            exit(started && cleanStop && bound && network.clean && network.outcomes==wanted ? 0 : 3)
        } catch {
            let e=error as NSError;print("OWNED_ORIGIN_VZ_REFUSED domain=\(e.domain) code=\(e.code)")
            try? pipe.fileHandleForWriting.close();if readerStarted{_=reader.wait(timeout:.now() + 3)};exit(4)
        }
    }
}
