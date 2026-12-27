// Non-shipping input check for a separately approved offline build.
// Never downloads files or runs package lifecycle hooks.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {constants} from "node:fs";
import {open,lstat,readFile,readdir} from "node:fs/promises";
import {join} from "node:path";
import {pathToFileURL} from "node:url";
const lockDigest="23fd7f47660097e377d64a3544a13cadcbe4a7f9753749620ae6b817f0752035";
export async function loadPlan(){
 const data=await readFile(new URL("./plan.json",import.meta.url));
 assert.equal(createHash("sha256").update(data).digest("hex"),lockDigest,"plan is not the reviewed lock");
 const p=JSON.parse(data),seen=new Set();assert.equal(p.total,105);assert.equal(p.selected.length,p.total);
 for(const item of p.selected){assert(/^[a-z0-9][a-z0-9.+-]+$/.test(item.name)&&!seen.has(item.name));seen.add(item.name);
  assert(["base","security"].includes(item.archive)&&["all","arm64"].includes(item.arch));
  assert(Number.isSafeInteger(item.compressed)&&item.compressed>0&&item.compressed<100000000);
  assert(/^[a-f0-9]{64}$/.test(item.sha256));const prefix=item.archive==="base"?"pool/main/":"pool/updates/main/";assert(item.path.startsWith(prefix)&&/^[a-zA-Z0-9_/.+~%-]+\.deb$/.test(item.path.slice(prefix.length))&&!item.path.includes(".."))}
 assert.equal(p.selected.reduce((n,x)=>n+x.compressed,0),156263396);return p;
}
export async function verifyFiles(dir,selected){
 const names=selected.map(p=>p.name+".deb").sort();assert.deepEqual((await readdir(dir)).sort(),names,"exact package set required");
 for(const p of selected){const file=join(dir,p.name+".deb");const s=await lstat(file);assert(s.isFile()&&s.size===p.compressed,"unexpected staged file type or size");
  const h=await open(file,constants.O_RDONLY|constants.O_NOFOLLOW);
  try{const meta=await h.stat();assert(meta.isFile()&&meta.size===p.compressed);const digest=createHash("sha256");let count=0;
   for await(const chunk of h.createReadStream({autoClose:false})){count+=chunk.length;assert(count<=p.compressed);digest.update(chunk)}
   assert.equal(count,p.compressed);assert.equal(digest.digest("hex"),p.sha256,"package hash mismatch");
  }finally{await h.close()}}
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){
 const p=await loadPlan();assert(process.argv.length===3&&["--lock-only","--offline-stage"].includes(process.argv[2]));
 if(process.argv[2]==="--offline-stage")await verifyFiles("/payload",p.selected);
 console.log(JSON.stringify({packages:p.total,compressedBytes:p.compressedBytes,additionalInstalledBytes:p.netInstalledBytes,checkedFiles:process.argv[2]==="--offline-stage"}));
}
