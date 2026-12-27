import test from "node:test";import assert from "node:assert/strict";import {readFileSync} from "node:fs";import {checked,createArgs,image,id} from "./helper.mjs";import {withOwnedBroker} from "./broker.mjs";
const nonce="fixture";const h=()=>({Image:id,Config:{Image:image,Labels:{"org.movieparty.owned-reference":nonce},User:"1001:1001",Entrypoint:["/usr/bin/node"],Cmd:["-e","source","card"]},Mounts:[],HostConfig:{NetworkMode:"none",ReadonlyRootfs:true,CapDrop:["ALL"],SecurityOpt:["no-new-privileges"],IpcMode:"private",Memory:1073741824,MemorySwap:1073741824,ShmSize:268435456,PidsLimit:150,Tmpfs:{"/tmp":"rw,noexec,nosuid,nodev,size=96m,mode=1777"}}});
test("strict owned guest declaration admits canonical configuration",()=>{assert.equal(checked(h(),nonce),true)});
for(const [k,v] of Object.entries({NetworkMode:"bridge",ReadonlyRootfs:false,Privileged:true,PortBindings:{443:[{}]},CapAdd:["NET_ADMIN"],Binds:["/tmp:/tmp"],IpcMode:"host",PidMode:"host",Memory:0,SecurityOpt:["seccomp=unconfined"],Devices:[{}],CapDrop:[],ExtraHosts:["extra"],Dns:["128.0.0.1"],VolumesFrom:["other"]})){
 test("refuses changed guest declaration: "+k,()=>{const x=h();x.HostConfig[k]=v;assert.throws(()=>checked(x,nonce))})}
test("refuses wrong identity, root, inherited proxy, image volumes",()=>{for(const fn of [x=>x.Image="bad",x=>x.Config.User="0",x=>x.Config.Env=["HTTP_PROXY=http://fixture.invalid"],x=>x.Mounts=[{Type:"volume",Destination:"/data"}]]){const x=h();fn(x);assert.throws(()=>checked(x,nonce))}});
test("only owned content identifiers cause any broker request, no URL input",async()=>{await withOwnedBroker(async(read,hits)=>{for(const bad of ["","other","https://example.org/","//x","../owned","owned-card-v1?x"]){await assert.rejects(read(bad));assert.equal(hits(),0)}const c=await read("owned-card-v1");assert.deepEqual(c,{name:"Movie Party reference",color:"#452e73",durationMs:1200});assert.equal(hits(),1);})});
test("no implicit pull, exposed display/ports, mounts or browser-sandbox bypass",()=>{const a=createArgs(nonce,"source",{});assert.ok(a.includes("--pull=never")&&a.includes("--network=none"));assert.ok(!a.some(s=>s.includes("--no-sandbox")||s.includes("host-gateway")||s.includes("/var/run")||s==="--privileged"));const src=readFileSync(new URL("./guest.cjs",import.meta.url),"utf8");assert.ok(!src.includes("--no-sandbox"));assert.ok(src.includes("--remote-debugging-pipe")&&!src.includes("--remote-debugging-port"));});

test("reviewed Debian plan and staged file integrity: strict positive and negatives",async()=>{
 const {loadPlan,verifyFiles}=await import("./debian-arm64/verify-staged.mjs");
 const {mkdtemp,writeFile,unlink,symlink,rm}=await import("node:fs/promises");
 const {tmpdir}=await import("node:os"),{join}=await import("node:path"),{createHash}=await import("node:crypto");const plan=await loadPlan();
 assert.equal(plan.selected.length,105);assert.equal(plan.selected.find(x=>x.name==="chromium-headless-shell").version,plan.version);
 const tmp=await mkdtemp(join(tmpdir(),"mp-owned-package-input-")),name="fixture",data=Buffer.from("owned inert bytes"),nameOnDisk=join(tmp,name+".deb");
 const selected=[{name,compressed:data.length,sha256:createHash("sha256").update(data).digest("hex")}];
 try{await assert.rejects(verifyFiles(tmp,selected));await writeFile(nameOnDisk,data);
 await verifyFiles(tmp,selected);await writeFile(nameOnDisk,Buffer.alloc(data.length));await assert.rejects(verifyFiles(tmp,selected),/hash mismatch/);
 await writeFile(nameOnDisk,data.subarray(1));await assert.rejects(verifyFiles(tmp,selected),/size/);await writeFile(nameOnDisk,data);
 await writeFile(join(tmp,"extra"),data);await assert.rejects(verifyFiles(tmp,selected),/exact package set/);await unlink(join(tmp,"extra"));
 await unlink(nameOnDisk);await symlink("unrelated-owned-target",nameOnDisk);await assert.rejects(verifyFiles(tmp,selected),/type or size/);
 }finally{await rm(tmp,{recursive:true,force:true})}
});
