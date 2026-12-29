import {readFileSync as read, writeFileSync as write, mkdirSync as mkdir, copyFileSync as copy} from "node:fs";
import {execFileSync as exec,spawnSync} from "node:child_process";
import {createHash} from "node:crypto";
import assert from "node:assert/strict";
const dir="/tmp", lists=dir+"/lists";mkdir(lists);
const opt=["-o","Dir::Etc::sourcelist=/tmp/sources.list","-o","Dir::Etc::sourceparts=-","-o","Dir::State::lists=/tmp/lists","-o","Dir::Cache::pkgcache=","-o","Dir::Cache::srcpkgcache=","-o","Debug::NoLocking=1"];
assert.equal(exec("id",["-u"],{encoding:"utf8"}).trim(),"65534");
assert.deepEqual(exec("ls",["/sys/class/net"],{encoding:"utf8"}).trim().split("\n"),["lo"]);
const status=read("/proc/self/status","utf8");
assert.match(status,/^NoNewPrivs:\s*1$/m);assert.match(status,/^CapEff:\s*0000000000000000$/m);
const pinned={
 "base-InRelease":"77737fa4b34f2693e982cc9ee35736816c35a7778fc2d326cc1bbf5b301fe1aa",
 "base-packages.xz":"2ddb1737692e8c45c53e8d57c0ce4cd21c78c5703b830c3226b1423566a06c00",
 "security-InRelease":"cbd07c0829dd94722c8a41bab0ebfecd4f9125e7e71eee035b7c9fca67f13729",
 "security-packages.xz":"673c8518f382b40d6c68f92e7e556bfc28631a84ec00d33b9fb4564c01259b8f"
};
for(const [p,sha] of Object.entries(pinned))assert.equal(createHash("sha256").update(read(p)).digest("hex"),sha);
const baseInventory=exec("dpkg-query",["-W","-f=${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n"],{encoding:"utf8"}).split("\n").filter(Boolean).sort().join("\n")+"\n";
assert.equal(createHash("sha256").update(baseInventory).digest("hex"),"7664c88d676a1b9fdd10c419c80fe845c5df794aacf2a62d403a08068bf880ce");
const trusted=[],all=new Map(),releases={};
for(const [key,codename,prefix,origin] of [
 ["base","bookworm","deb.debian.org_debian_dists_bookworm","https://deb.debian.org/debian"],
 ["security","bookworm-security","deb.debian.org_debian-security_dists_bookworm-security","https://deb.debian.org/debian-security"]
]){
 const rel=key+"-InRelease",xz=key+"-packages.xz";
 const sig=exec("gpgv",["--status-fd=1","--keyring","/usr/share/keyrings/debian-archive-keyring.gpg",rel],{encoding:"utf8"});const signers=sig.split("\n").filter(l=>l.includes(" VALIDSIG ")).map(l=>l.split(" ")[2]).sort();
const expected=(key==="base"?["4CB50190207B4758A3F73A796ED0E7B82643E131","B8E5F13176D2A7A75220028078DBA3BC47EF2265","4D64FEC119C2029067D6E791F8D2585B8783D481"]:["ED541312A33F1128F10B1C6C54404762BBB6E853","B0CAB9266E8C3929798B3EEEBDE6D2B9216EC7A8"]).sort();
assert.deepEqual(signers,expected);
 const s=read(rel,"utf8"),header=n=>s.match(new RegExp("^"+n+": (.+)$","m"))?.[1];assert.equal(header("Origin"),"Debian");assert.equal(header("Codename"),codename);
 const date=Date.parse(header("Date")), exp=Date.parse(header("Valid-Until")??"");assert(Number.isFinite(date)&&date<=Date.now()+60000);
 if(key==="security"||Number.isFinite(exp))assert(exp>=Date.now());
 const section=s.split("\nSHA256:\n")[1]?.split(/\n[^ ]/)[0];const row=section?.split("\n").map(l=>l.trim().split(/\s+/)).find(a=>a[2]==="main/binary-arm64/Packages.xz");assert(row);
 const data=read(xz);assert.equal(data.length,Number(row[1]));assert.equal(createHash("sha256").update(data).digest("hex"),row[0]);
 releases[key]={codename,date:header("Date"),validUntil:header("Valid-Until")??null,indexSha256:row[0],signedBy:sig.split("\n").filter(l=>l.includes(" VALIDSIG ")).map(l=>l.split(" ")[2])};
 copy(rel,lists+"/"+prefix+"_InRelease");const out=exec("/usr/lib/apt/apt-helper",["cat-file",xz],{maxBuffer:110*1024*1024});write(lists+"/"+prefix+"_main_binary-arm64_Packages",out);
 // Only collect fields used in the exact resolver plan, without indexed data leaking from container.
 const str=out.toString("utf8");let i=0,j;while((j=str.indexOf("\n\n",i))>=0){const entry=str.slice(i,j);i=j+2;const o={};for(const n of ["Package","Version","Architecture","Size","Installed-Size","Filename","SHA256"]){const m=entry.match(new RegExp("^"+n+": (.+)$","m"));if(m)o[n]=m[1]}
 if(["arm64","all"].includes(o.Architecture))all.set(o.Package+"="+o.Version,{...o,archive:key});}
 trusted.push("deb [arch=arm64 signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] "+origin+" "+codename+" main");
}
write("/tmp/sources.list",trusted.join("\n")+"\n");
const ver="1:7.2+dfsg-7+deb12u18+b3",pkg="qemu-utils";const policy=exec("apt-cache",[...opt,"policy",pkg],{encoding:"utf8"});assert(policy.includes("Candidate: "+ver),policy);
const sim=exec("apt-get",[...opt,"--simulate","--no-install-recommends","--no-remove","--no-upgrade","install",pkg+"="+ver],{encoding:"utf8",maxBuffer:1000000});
assert(!/^Remv /m.test(sim));const inputs=sim.split("\n").filter(s=>s.startsWith("Inst "));assert(inputs.length&&inputs.length<=40);
const selected=inputs.map(s=>{const m=/^Inst ([a-z0-9+.:~-]+)(?: \[[^\]]+\])? \(([^ ]+) /.exec(s);assert(m,s);const name=m[1].split(":")[0],o=all.get(name+"="+m[2]);assert(o,m[1]+"="+m[2]);assert(/^pool\/[a-z0-9_/.+~%-]+$/i.test(o.Filename)&&!o.Filename.includes("..")&&/^[a-f0-9]{64}$/.test(o.SHA256));const r=spawnSync("dpkg-query",["-W","-f=${db:Status-Abbrev}\t${Installed-Size}",name],{encoding:"utf8"});
 const old=r.status===0&&r.stdout.startsWith("ii ")?Number(r.stdout.split("\t")[1])*1024:0;return {name,version:o.Version,arch:o.Architecture,archive:o.archive,path:o.Filename,sha256:o.SHA256,compressed:Number(o.Size),installed:Number(o["Installed-Size"])*1024,oldInstalled:old};});
const sum=k=>selected.reduce((s,x)=>s+x[k],0);
assert(selected.some(x=>x.name===pkg&&x.version===ver&&x.sha256==="ba18b98c2f5d5cbc142f1c79990e7c23064e39cf117451f24ac4930de5e0c77f"));
assert(selected.every(x=>x.oldInstalled===0)&&!selected.some(x=>x.name==="qemu-block-extra"));
assert(sum("compressed")<=32*1024*1024&&sum("installed")<=128*1024*1024);
const finalInventory=exec("dpkg-query",["-W","-f=${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n"],{encoding:"utf8"}).split("\n").filter(Boolean).sort().join("\n")+"\n";
assert.equal(baseInventory,finalInventory);
console.log(JSON.stringify({schema:1,mode:"converter-only signed metadata offline simulation; no package download, install, conversion or guest boot",base:"node@sha256:6c74791e557ce11fc957704f6d4fe134a7bc8d6f5ca4403205b2966bd488f6b3",releases,version:ver,total:selected.length,compressedBytes:sum("compressed"),installedBytes:sum("installed"),oldInstalledBytes:sum("oldInstalled"),netInstalledBytes:sum("installed")-sum("oldInstalled"),selected},null,2));
