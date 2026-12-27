// Development-only, not registered in the renderer, IPC, app or guest.
// A single owned fixture endpoint/port, sealed body, no arbitrary URL or relay.
import https from "node:https";
import {once} from "node:events";
import {createHash} from "node:crypto";
const name="movie-party-owned.test",address="127.0.0.1",path="/reference/scene-v1.json";
const scene=Buffer.from('{"title":"Owned scene","durationMs":1200}');
const digest=createHash("sha256").update(scene).digest("hex");
const denied=()=>new Error("Owned reference is not available");
async function localServer(options,handler){
 const sockets=new Set(),server=https.createServer(options,handler);
 let connections=0;
 server.on("connection",s=>{connections++;sockets.add(s);s.on("close",()=>sockets.delete(s))});
 server.listen(0,address);await once(server,"listening");
 return {port:server.address().port,connections:()=>connections,close:()=>new Promise((resolve,reject)=>{
   server.close(err=>err?reject(err):resolve());for(const s of sockets)s.destroy();
 })};
}
export async function withOwnedHttpsPublisher(identity,mode,run){
 // Credentials are fresh disposable fixture input supplied by the local test.
 // They are neither OS trust nor provider/session/room credentials.
 if(!["normal","redirect","corrupt","delayed","unlisted-address"].includes(mode))throw denied();
 const tracker={originRequests:0,lookups:0,unexpectedRequests:0}, revoked=new AbortController();
 let began,pending;const requestObserved=new Promise(resolve=>{began=resolve});
 const outside=await localServer(identity,(_q,r)=>{tracker.unexpectedRequests++;r.writeHead(404).end()});
 let origin;
 try{
  origin=await localServer(identity,(q,r)=>{
    tracker.originRequests++;began();
    if(q.method!=="GET"||q.url!==path||q.headers.cookie||q.headers.authorization){r.writeHead(404).end();return}
    if(mode==="redirect"){r.writeHead(302,{location:"https://"+name+":"+outside.port+"/other"}).end();return}
    const body=mode==="corrupt"?Buffer.alloc(scene.length,32):scene;
    r.writeHead(200,{"content-type":"application/json","content-length":body.length});
    if(mode==="delayed"){r.write(body.subarray(0,1));pending=()=>r.end(body.subarray(1));return}r.end(body);
  });
  const observe=()=>({...tracker,originConnections:origin.connections(),deniedConnections:outside.connections(),revoked:revoked.signal.aborted});
  const read=async id=>{
    // No URL/header/port/query supplied by guest. The synthetic address set
    // must be wholly admissible. A changed or mixed set produces no socket.
    if(revoked.signal.aborted||id!=="owned-scene-v1")throw denied();
    const entries=mode==="unlisted-address"?[address,"192.0.2.1"]:[address];
    if(entries.length!==1||entries[0]!==address)throw denied();
    const pin=entries[0],port=origin.port;
    const lookup=(host,opts,cb)=>{
      tracker.lookups++;
      if(host!==name||revoked.signal.aborted)return cb(denied());
      if(opts.all)return cb(null,[{address:pin,family:4}]);
      cb(null,pin,4);
    };
    // Use a dedicated HTTPS agent (never the global proxy/connection pool),
    // default TLS hostname checking, trust only the fixture leaf. This does
    // not follow redirects or expose arbitrary request headers/methods.
    const agent=new https.Agent({keepAlive:false});
    try{return await new Promise((resolve,reject)=>{
      const signal=AbortSignal.any([revoked.signal,AbortSignal.timeout(2000)]);
      let finished=false;const refuse=()=>{if(!finished){finished=true;reject(denied())}};
      const request=https.request({hostname:name,servername:name,port,path,method:"GET",family:4,autoSelectFamily:false,lookup,
        rejectUnauthorized:true,minVersion:"TLSv1.2",ca:identity.cert,headers:{accept:"application/json"},agent,signal},res=>{
        const fail=()=>{refuse();res.destroy()};
        if(!res.socket.authorized||res.socket.remoteAddress!==pin||res.socket.remotePort!==port||res.statusCode!==200||
           res.headers.location!==undefined||res.headers["content-type"]!=="application/json"||res.headers["content-encoding"]||
           res.headers["content-length"]!==String(scene.length)){fail();return}
        let n=0;const chunks=[];
        res.on("data",b=>{n+=b.length;if(n>scene.length)fail();else chunks.push(b)});
        res.on("aborted",refuse);res.on("error",refuse);
        res.on("end",()=>{const data=Buffer.concat(chunks);if(revoked.signal.aborted||n!==scene.length||
            createHash("sha256").update(data).digest("hex")!==digest){fail();return}
          if(!finished){finished=true;resolve(JSON.parse(data.toString("utf8")))}});
      });request.on("error",refuse);request.end();
    })}finally{agent.destroy()}
  };
  return await run({read,observe,revoke:()=>revoked.abort(),requestObserved});
 }finally{revoked.abort();if(pending)pending();if(origin)await origin.close();await outside.close()}
}
