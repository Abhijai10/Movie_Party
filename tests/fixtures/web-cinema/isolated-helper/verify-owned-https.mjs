// Explicit owned integration test; requires a local OpenSSL CLI. Not a
// platform readiness claim. No signing authority or machine trust is edited.
import {execFileSync} from "node:child_process";
import {mkdtemp,readFile,writeFile,rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import assert from "node:assert/strict";
import {withOwnedHttpsPublisher} from "./owned-https.mjs";
const certdir=await mkdtemp(join(tmpdir(),"mp-owned-tls-"));
async function identity(stem,hostname){
 const cfg=join(certdir,stem+".cnf"),cert=join(certdir,stem+".crt"),key=join(certdir,stem+".key");
 await writeFile(cfg,"[req]\nprompt=no\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\nCN="+hostname+"\n[v3]\nsubjectAltName=DNS:"+hostname+"\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n",{mode:0o600});
 execFileSync("openssl",["req","-x509","-newkey","rsa:2048","-nodes","-sha256","-days","1","-config",cfg,"-keyout",key,"-out",cert],{stdio:"ignore",timeout:15000});
 return {cert:await readFile(cert),key:await readFile(key)};
}
const rows=[];
try{
 const good=await identity("owned","movie-party-owned.test"),wrong=await identity("different","different-owned.test");
 for(const [label,cert,mode] of [["normal",good,"normal"],["unlisted resource",good,"normal"],["unlisted address set",good,"unlisted-address"],
  ["unexpected redirect",good,"redirect"],["wrong body",good,"corrupt"],["different certificate hostname",wrong,"normal"],
  ["retired in flight",good,"delayed"],["retired before read",good,"normal"]]){
  await withOwnedHttpsPublisher(cert,mode,async ctx=>{
   switch(label){
   case "normal":assert.deepEqual(await ctx.read("owned-scene-v1"),{title:"Owned scene",durationMs:1200});break;
   case "unlisted resource":await assert.rejects(ctx.read("unlisted-reference"));break;
   case "retired before read":ctx.revoke();await assert.rejects(ctx.read("owned-scene-v1"));break;
   case "retired in flight":{const p=assert.rejects(ctx.read("owned-scene-v1"));let timer;try{await Promise.race([ctx.requestObserved,new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error("reference did not reach owned origin")),2500)})])}finally{clearTimeout(timer);ctx.revoke()}await p;break}
   default:await assert.rejects(ctx.read("owned-scene-v1"));
   }
   const obs=ctx.observe();assert.equal(obs.deniedConnections,0);assert.equal(obs.unexpectedRequests,0);
   const pre=label==="unlisted resource"||label==="unlisted address set"||label==="retired before read";
   assert.equal(obs.lookups,pre?0:1);assert.equal(obs.originConnections,pre?0:1);
   assert.equal(obs.originRequests,pre||label==="different certificate hostname"?0:1);
   rows.push({label,...obs});
  });
 }
 console.log(JSON.stringify({mode:"owned-host HTTPS and second independent TCP counter only",cases:rows,remoteOriginsEnabled:0,shipping:false,guestBrowserExecuted:false},null,2));
}finally{await rm(certdir,{recursive:true,force:true})}
