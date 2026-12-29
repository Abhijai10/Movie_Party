import Foundation
import CryptoKit
import Darwin

@main struct OwnedGuestResourceWireTests {
    static let mainLease = UUID(uuidString:"aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa")!
    static let revoked = UUID(uuidString:"bbbbbbbb-bbbb-4bbb-bbbb-bbbbbbbbbbbb")!
    static let expired = UUID(uuidString:"cccccccc-cccc-4ccc-cccc-cccccccccccc")!
    static let foreign = UUID(uuidString:"ffffffff-ffff-4fff-ffff-ffffffffffff")!
    static func claim(_ token: UUID = mainLease, _ generation: UInt64 = 1, _ resource: OwnedOriginResource = .document) -> OwnedGuestResourceClaim {
        .init(lease: token, generation: generation, resource: resource)
    }
    static func sha(_ data: Data) -> String { SHA256.hash(data: data).map { String(format:"%02x",$0) }.joined() }
    static func pair() -> [Int32] {
        var fds:[Int32]=[-1,-1]; precondition(socketpair(AF_UNIX,SOCK_STREAM,0,&fds)==0);return fds
    }
    static func sendAll(_ fd: Int32, _ bytes: Data) {
        precondition(bytes.withUnsafeBytes { send(fd,$0.baseAddress,$0.count,0) } == bytes.count)
    }
    static func main() throws {
        let profile=try OwnedGuestLeaseProfile(main:mainLease,revoked:revoked,expired:expired)
        let document=OwnedFixtureScene.guestRenderer.body(.document), asset=OwnedFixtureScene.guestRenderer.body(.asset)
        precondition(document.count==438 && sha(document)=="fa59bf5458a63fa77b03d5281fa9af3fdca14235a56fa942b961667197f72113")
        precondition(asset.count==93 && sha(asset)=="6afe44e0aadeee2bc9c0a23a37b06a975d9e6b9b4fa1cc69fee8602fcc4de25d")
        print("PASS exact cross-language developer document and valid original asset digests")
        let good=claim().bytes
        precondition(OwnedGuestResourceClaim.parse(good,eof:true)==claim())
        for input in [good+Data("X".utf8),Data("MPW4/3 https://example.com\n".utf8),Data(String(data:good,encoding:.ascii)!.uppercased().utf8),Data(String(data:good,encoding:.ascii)!.replacingOccurrences(of:" 1 ",with:" 01 ").utf8),Data(repeating:65,count:97)] { precondition(OwnedGuestResourceClaim.parse(input,eof:true)==nil) }
        precondition(OwnedGuestResourceClaim.parse(good,eof:false)==nil)
        print("PASS exact canonical resource-ID framing, EOF, trailing/malformed/case/decimal negatives")
        var core=OwnedGuestResourceCore(profile:profile), time:UInt64=100, calls:[OwnedOriginResource]=[]
        func now()->UInt64 { time+=1;return time }
        func connector(_ ticket:OwnedConnectionTicket)throws->OwnedVerifiedFixtureResponse {
            let resource=ticket.resource;calls.append(resource);let body=OwnedFixtureScene.guestRenderer.body(resource)
            return .init(envelope:.init(status:200,contentType:resource.contentType,byteCount:body.count,redirectPresent:false,authChallengePresent:false),body:body)
        }
        let cases:[(Data,OwnedGuestWireOutcome)]=[(Data("MPW4/3 https://invalid.example\n".utf8),.malformed),(good+Data("X".utf8),.malformed),(claim(foreign).bytes,.foreign),(claim(revoked,2).bytes,.revoked),(claim(expired,3).bytes,.expired),(good,.document),(claim(mainLease,1,.asset).bytes,.asset),(good,.replay)]
        for (input,outcome) in cases {
            let result=core.process(input,eof:true,now:now,retired:{false},connector:connector)
            precondition(result.0==outcome)
            switch outcome {
            case .document:precondition(result.1==claim().response(document))
            case .asset:precondition(result.1==claim(mainLease,1,.asset).response(asset))
            default:precondition(result.1==nil)
            }
        }
        precondition(calls==[.document,.asset]&&core.attempts==8&&core.accepted==2)
        precondition(core.process(good,eof:true,now:now,retired:{false},connector:connector).0 == .stopped && calls.count==2)
        print("PASS eight finite wire requests, two admitted synthetic sink calls, genuine six refusal outcomes and cap")
        var interrupted=OwnedGuestResourceCore(profile:profile)
        precondition(interrupted.process(good,eof:true,now:now,retired:{true},connector:connector).0 == .stopped && calls.count==2)
        var wrong=OwnedGuestResourceCore(profile:profile)
        let bad=wrong.process(good,eof:true,now:now,retired:{false},connector:{_ in .init(envelope:.init(status:200,contentType:"text/html; charset=utf-8",byteCount:1,redirectPresent:false,authChallengePresent:false),body:Data([1]))})
        precondition(bad.0 == .transportFailure && bad.1==nil && wrong.process(good,eof:true,now:now,retired:{false},connector:connector).0 == .replay && calls.count==2)
        print("PASS retired before I/O, wrong received bytes and no reopening")
        let fds=pair();let io=try OwnedGuestFrameIO(fd:fds[0],retired:{false})
        sendAll(fds[1],good.prefix(7));sendAll(fds[1],good.dropFirst(7));precondition(shutdown(fds[1],SHUT_WR)==0)
        let read=try io.read();precondition(read==good)
        let response=claim().response(document);try io.write(response);close(fds[0]);var received=Data(),buf=[UInt8](repeating:0,count:1024)
        while true { let n=buf.withUnsafeMutableBytes{recv(fds[1],$0.baseAddress,$0.count,0)};precondition(n>=0);if n==0{break};received.append(contentsOf:buf.prefix(n)) }
        close(fds[1]);precondition(received==response)
        let over=pair(),badIO=try OwnedGuestFrameIO(fd:over[0],retired:{false});sendAll(over[1],Data(repeating:65,count:97));precondition(shutdown(over[1],SHUT_WR)==0)
        do { _=try badIO.read();fatalError("accepted overlong") } catch {precondition(error as? OwnedFixtureFailure == .invalidFrame)}
        close(over[0]);close(over[1])
        print("PASS actual owned AF_UNIX socketpair fragmented request/response EOF and overlong refusal")
        let topology=try OwnedLoopbackTopology(["--reviewed-owned-loopback",String(repeating:"a",count:32),"40001","40002","40003","40004"])
        var grant=try OwnedOriginAdmission(lease:mainLease,generation:1,start:1,deadline:100)
        let request=OwnedOriginRequest(lease:mainLease,generation:1,resourceID:OwnedOriginResource.document.rawValue,scheme:"https",host:OwnedOriginResource.document.host,port:443,path:OwnedOriginResource.document.path,method:"GET",hasBody:false,hasForwardedHeaders:false)
        let resolution=try grant.admit(request,now:2),ticket=try grant.pin(resolution,answers:[.document],now:3)
        do { _=try OwnedLoopbackFixtureTransport(topology:topology).verifiedExchange(ticket,scene:.guestRenderer,retired:{true});fatalError("retired connect") }catch{precondition(error as? OwnedFixtureFailure == .retired)}
        print("PASS actual transport retired before any socket creation")
        print("OWNED_VSOCK_WIRE_LOCAL_PASS groups=6 tcp=0 dns=0 guest=0 provider=0")
    }
}
