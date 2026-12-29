import Foundation
import AppKit
import CryptoKit
import Virtualization
import Darwin

private let exactVisibleBootApproved = false

// All collector state is protected by its NSLock.
private final class VisibleSerial: @unchecked Sendable {
    private let lock=NSLock()
    private var data=Data(), overflow=false
    func append(_ x:Data){
        lock.lock();defer{lock.unlock()}
        let remain=1_048_576-data.count
        if x.count>remain{overflow=true}
        data.append(x.prefix(remain))
    }
    func snapshot()->(Data,Bool){lock.lock();defer{lock.unlock()};return(data,overflow)}
}
@available(macOS 15.2,*)
private final class VisibleLifecycle:NSObject,VZVirtualMachineDelegate {
    private let lock=NSLock()
    private var started=false,finished=false,clean=false,forced=false
    func running(){lock.lock();started=true;lock.unlock()}
    func force(){lock.lock();forced=true;lock.unlock()}
    func finish(_ ok:Bool){lock.lock();defer{lock.unlock()};guard !finished else{return};finished=true;clean=ok}
    func state()->(Bool,Bool,Bool){lock.lock();defer{lock.unlock()};return(started,finished,started && finished && clean && !forced)}
    func guestDidStop(_ virtualMachine:VZVirtualMachine){finish(true)}
    func virtualMachine(_ virtualMachine:VZVirtualMachine,didStopWithError error:Error){let e=error as NSError;print("OWNED_VISIBLE_VZ_ERROR domain=\(e.domain) code=\(e.code)");finish(false)}
}
@available(macOS 15.2,*)
@MainActor
private func ownViewColors(_ view:VZVirtualMachineView)->(Bool,String) {
    // Public AppKit NSView caching of only the helper's own VZ view.
    // No desktop/window-list/ScreenCaptureKit or screen-recording permission.
    guard let rep=view.bitmapImageRepForCachingDisplay(in:view.bounds),
          rep.pixelsWide>0,rep.pixelsWide<=2048,rep.pixelsHigh>0,rep.pixelsHigh<=1280 else {
        return(false,"bitmap-unavailable")
    }
    view.cacheDisplay(in:view.bounds,to:rep)
    func near(_ c:NSColor?,_ r:CGFloat,_ g:CGFloat,_ b:CGFloat)->Bool{
        guard let x=c?.usingColorSpace(.sRGB),x.alphaComponent>0.9 else{return false}
        return abs(x.redComponent-r)<0.045 && abs(x.greenComponent-g)<0.045 && abs(x.blueComponent-b)<0.045
    }
    var bg=0,card=0,centerCard=0,corners=0
    for j in 0..<20 {
        for i in 0..<32{
            let x=min(rep.pixelsWide-1,(2*i+1)*rep.pixelsWide/64)
            let y=min(rep.pixelsHigh-1,(2*j+1)*rep.pixelsHigh/40)
            let color=rep.colorAt(x:x,y:y)
            if near(color,22/255.0,32/255.0,57/255.0){bg+=1;if (i==0 || i==31) && (j==0 || j==19){corners+=1}}
            if near(color,69/255.0,46/255.0,115/255.0){card+=1;if i>=8 && i<24 && j>=6 && j<14{centerCard+=1}}
        }
    }
    let valid=bg>=180 && card>=8 && centerCard>=6 && corners==4
    guard valid,let png=rep.representation(using:.png,properties:[:]),png.count<=4*1024*1024 else{
        return(false,"unverified width=\(rep.pixelsWide) height=\(rep.pixelsHigh) bg=\(bg) card=\(card) center=\(centerCard) corners=\(corners)")
    }
    let sha=SHA256.hash(data:png).map{String(format:"%02x",$0)}.joined()
    return(true,"width=\(rep.pixelsWide) height=\(rep.pixelsHigh) bg=\(bg) card=\(card) center=\(centerCard) corners=\(corners) ownViewSHA256=\(sha)")
}
@available(macOS 15.2,*)
@main struct OwnedVisibleBoot {
    @MainActor static func main(){
        guard exactVisibleBootApproved && CommandLine.arguments.dropFirst()==["--reviewed-owned-visible"] else{
            print("OWNED_VISIBLE_REFUSED unreviewed");exit(2)
        }
        let pipe=Pipe(),serial=VisibleSerial(),reader=DispatchGroup()
        var reading=false
        var window:NSWindow?=nil,view:VZVirtualMachineView?=nil
        do {
            guard VZVirtualMachine.isSupported else{throw InventoryVZError.declaration}
            let config=try makeVisibleNoNICConfiguration(output:pipe.fileHandleForWriting)
            let app=NSApplication.shared
            app.setActivationPolicy(.accessory)
            app.finishLaunching()
            let life=VisibleLifecycle()
            let vm=VZVirtualMachine(configuration:config,queue:.main)
            guard vm.networkDevices.isEmpty,vm.socketDevices.isEmpty,
                  vm.graphicsDevices.count==1,vm.graphicsDevices[0].displays.count==1,
                  vm.graphicsDevices[0].displays[0].sizeInPixels==CGSize(width:1024,height:640) else{throw InventoryVZError.declaration}
            vm.delegate=life
            reader.enter();reading=true
            DispatchQueue.global().async{
                while true{
                    let data=pipe.fileHandleForReading.availableData
                    if data.isEmpty{break};serial.append(data)
                }
                reader.leave()
            }
            vm.start{result in
                switch result{
                case .success:life.running();print("OWNED_VISIBLE_VZ_START_OK")
                case .failure(let e):let a=e as NSError;print("OWNED_VISIBLE_VZ_START_REFUSED domain=\(a.domain) code=\(a.code)");life.finish(false)
                }
            }
            let deadline=Date().addingTimeInterval(210)
            var prepared=false,shown=false,viewVerified=false,offscreenVerified=false
            var showDeadline=Date.distantFuture,nextSample=Date.distantFuture,attempt=0,offscreenAttempt=0
            while Date()<deadline && !life.state().1 && !serial.snapshot().1 {
                let text=String(decoding:serial.snapshot().0,as:UTF8.self)
                // Do not display boot, console, errors, or any other content.
                // Only the exact owned synthetic guest's independently
                // validated-card-ready marker can create this view.
                if !prepared && text.split(whereSeparator:{$0.isNewline}).contains("MPW4_VISIBLE_READY_FOR_VIEW") {
                    let r=NSRect(x:0,y:0,width:640,height:400)
                    let v=VZVirtualMachineView(frame:r);v.automaticallyReconfiguresDisplay=false;v.capturesSystemKeys=false;v.virtualMachine=vm
                    let w=NSWindow(contentRect:r,styleMask:[.titled],backing:.buffered,defer:false)
                    w.title="Movie Party owned synthetic graphics proof"
                    w.isReleasedWhenClosed=false;w.ignoresMouseEvents=true;w.contentView=v
                    // Prefer a hidden own view, with no AppKit app activation.
                    // Only if its public cache fails twice can this single
                    // bounded, non-key synthetic window be shown.
                    w.center()
                    window=w;view=v;prepared=true;nextSample=Date().addingTimeInterval(0.5)
                    print("OWNED_VISIBLE_VIEW_CREATED size=640x400 noInput=true")
                }
                if let v=view,!shown,!viewVerified,offscreenAttempt<2,Date()>=nextSample {
                    let (yes,summary)=ownViewColors(v);offscreenAttempt+=1
                    print("OWNED_VISIBLE_OFFSCREEN_SAMPLE index=\(offscreenAttempt) verified=\(yes) \(summary)")
                    if yes{viewVerified=true;offscreenVerified=true}
                    else if offscreenAttempt==2 {
                        // No makeKeyAndOrderFront, activation, keyboard
                        // forwarding, pointer device or other-window capture.
                        window?.orderFront(nil)
                        shown=true;showDeadline=Date().addingTimeInterval(5)
                        print("OWNED_VISIBLE_VIEW_SHOWN size=640x400 noInput=true")
                    }
                    nextSample=Date().addingTimeInterval(0.5)
                }
                if let v=view,window?.isVisible==true,!viewVerified,attempt<5,Date()>=nextSample {
                    let (yes,summary)=ownViewColors(v);attempt+=1;nextSample=Date().addingTimeInterval(0.75)
                    print("OWNED_VISIBLE_VIEW_SAMPLE index=\(attempt) verified=\(yes) \(summary)")
                    if yes{viewVerified=true}
                }
                if shown,Date()>=showDeadline{window?.orderOut(nil)}
                if !RunLoop.current.run(mode:.default,before:Date().addingTimeInterval(0.1)) {Thread.sleep(forTimeInterval:0.02)}
            }
            window?.orderOut(nil);view?.virtualMachine=nil;window?.close()
            if !life.state().1 {
                life.force();print("OWNED_VISIBLE_STOP_BOUNDARY")
                if vm.canStop{vm.stop{_ in life.finish(false)}}
                let until=Date().addingTimeInterval(8)
                while Date()<until && !life.state().1{_ = RunLoop.current.run(mode:.default,before:Date().addingTimeInterval(0.1))}
            }
            try pipe.fileHandleForWriting.close()
            let drained=reader.wait(timeout:.now()+3) == .success
            let (raw,overflow)=serial.snapshot();let (started,stopped,clean)=life.state()
            fflush(stdout);var framed=raw;framed.append(0x0a);FileHandle.standardOutput.write(framed)
            let bound=drained && !overflow
            print("OWNED_VISIBLE_VZ_RESULT started=\(started) cleanStop=\(stopped && clean && drained) serialBound=\(bound) viewPrepared=\(prepared) viewShown=\(shown) offscreenVerified=\(offscreenVerified) ownViewVerified=\(viewVerified)")
            // Physical and guest-render proof may pass separately from
            // AppKit own-view cache; no false framebuffer acceptance.
            exit(started && stopped && clean && bound ? 0 : 3)
        }catch{
            let e=error as NSError;print("OWNED_VISIBLE_REFUSED domain=\(e.domain) code=\(e.code)")
            window?.orderOut(nil);view?.virtualMachine=nil;window?.close()
            try? pipe.fileHandleForWriting.close()
            if reading{_ = reader.wait(timeout:.now()+3)}
            exit(4)
        }
    }
}
