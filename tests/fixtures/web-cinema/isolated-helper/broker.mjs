// Developer-only owned source. The guest supplies a resource identifier, never a URL or headers.
import http from "node:http";
import { once } from "node:events";
import { createHash } from "node:crypto";
const sha=b=>createHash("sha256").update(b).digest("hex");
const owned=Buffer.from(JSON.stringify({name:"Movie Party reference",color:"#452e73",durationMs:1200}));
const expected=sha(owned), pathname="/owned/reference/card-v1.json";
export async function withOwnedBroker(run){
 let hits=0;
 const origin=http.createServer((q,r)=>{hits++;
   if(q.method!=="GET"||q.url!==pathname||q.headers.cookie||q.headers.authorization){r.writeHead(404).end();return;}
   r.writeHead(200,{"content-type":"application/json","content-length":owned.length});r.end(owned);
 });
 origin.listen(0,"127.0.0.1");await once(origin,"listening");
 const port=origin.address().port;
 // No caller-selectable authority. This isolated fixture is the sole exception
 // for the local test listener. There are deliberately no live catalogue entries.
 const read=async id=>{
   if(id!=="owned-card-v1")throw new Error("unknown resource");
   return new Promise((resolve,reject)=>{
    const q=http.get({host:"127.0.0.1",port,path:pathname,agent:false,headers:{accept:"application/json"},timeout:1500},res=>{
     const fail=()=>{res.destroy();reject(new Error("reference response refused"));};
     if(res.socket.remoteAddress!=="127.0.0.1"||res.socket.remotePort!==port||res.statusCode!==200||res.headers.location||res.headers["content-encoding"]||res.headers["content-type"]!=="application/json"||res.headers["content-length"]!==String(owned.length)){fail();return;}
     let len=0;const parts=[];res.on("data",b=>{len+=b.length;if(len>owned.length)fail();else parts.push(b)});res.on("error",reject);res.on("end",()=>{const b=Buffer.concat(parts);if(b.length!==owned.length||sha(b)!==expected){fail();return;}resolve(JSON.parse(b.toString("utf8")))});
    });q.on("timeout",()=>q.destroy(new Error("owned origin timeout")));q.on("error",reject);
   });
 };
 try{return await run(read,()=>hits)}finally{await new Promise(resolve=>origin.close(resolve));}
}
