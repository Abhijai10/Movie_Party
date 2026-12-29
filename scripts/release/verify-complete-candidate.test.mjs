import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import {afterEach,describe,it,expect} from "vitest";
import {create, hashFile, readPublicKey} from "./manifest.mjs";
import {verifyCompleteCandidate} from "./verify-complete-candidate.mjs";
import {expectedBuildQualification} from "./build-qualification.mjs";
import {verifyX64PE} from "./verify-windows-package.mjs";
import {inventoryDirectory} from "./artifacts.mjs";
import {RUNTIME_LIBRARIES,LICENSE_FILES,verifyNativeRuntime} from "./verify-macos-native.mjs";
async function fixtureNativeClosure(dir,platform) {
  if(platform==="windows-x64"){
    const pin=JSON.parse(fs.readFileSync(new URL("./windows-lgpl-pin.json",import.meta.url),"utf8"));
    return {dll:{sha256:pin.payload_sha256["libmpv-2.dll"],size:300},notice:await hashFile(new URL("../../src-tauri/third-party/THIRD_PARTY_NOTICES.md",import.meta.url))};
  }
  const runtime=path.join(dir,"synthetic-closure");
  fs.mkdirSync(path.join(runtime,"licenses"),{recursive:true});
  for(const name of RUNTIME_LIBRARIES) fs.writeFileSync(path.join(runtime,name),"fixture-only native "+name);
  for(const name of LICENSE_FILES) fs.writeFileSync(path.join(runtime,"licenses",name),"fixture-only notice "+name);
  return verifyNativeRuntime(runtime,{inspect:file=>({arch:"arm64",deps:["@loader_path/"+path.basename(file),"/usr/lib/libSystem.B.dylib"],rpaths:[]})});
}
const roots=[];
const source="0123456789abcdef0123456789abcdef01234567",version="0.9.13",protocol="1.0";
async function fixture({unsigned=false,missing=false,stale=false,phoneEdit,closureEdit,physicalEdit,hostedEdit,qualificationEdit}={}){
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),"mp-guard-fixture-")); roots.push(dir);
  const directory=path.join(dir,"candidate");fs.mkdirSync(directory);
  const keys=crypto.generateKeyPairSync("ed25519");
  const key=path.join(dir,"fixture-private.pem"),publicKey=path.join(dir,"fixture-public.pem");
  fs.writeFileSync(key,keys.privateKey.export({type:"pkcs8",format:"pem"}));
  fs.writeFileSync(publicKey,keys.publicKey.export({type:"spki",format:"pem"}));
  const evidence={source_sha:source,version,protocol,hosted:{source_sha:stale?"0".repeat(40):source,status:"passed"},
    physical_acceptance:{status:"passed"},artifacts:[]};
  const artifact=[];
  for(const platform of (missing?["macos-aarch64"]:["macos-aarch64","windows-x64"])){
    const mac=platform==="macos-aarch64";
    const name="Movie-Party-v"+version+"-"+source.slice(0,12)+"-"+platform+(mac?".app.zip":"-setup.exe");
    const file=path.join(directory,name); fs.writeFileSync(file,"synthetic mock "+platform);
    artifact.push(platform+":"+file);
    const phone = await Promise.all(["index.html","app.js","styles.css"].map(async name=>({
      name,...await hashFile(new URL("../../src-tauri/mobile-web/"+name,import.meta.url))
    })));
    const closure=await fixtureNativeClosure(dir,platform);
    evidence.artifacts.push({platform,artifact:{name,...await hashFile(file)},verification:"native-inspected",
      architecture:mac?"arm64":"x64",embedded_identity:"MP_BUILD_IDENTITY_V1|"+source+"|"+version+"|"+protocol+"|",
      embedded_qualification:qualificationEdit?qualificationEdit(platform,expectedBuildQualification(platform,source,version)):expectedBuildQualification(platform,source,version),
      phone_remote:phoneEdit?phoneEdit(platform,phone):phone,deep_link:true,native_closure:closureEdit?closureEdit(platform,closure):closure,licensing_verified:true,
      signature_status:unsigned?"ad-hoc":mac?"developer-id":"authenticode-valid",notarization:"verified"});
  }
  const hosted={...evidence.hosted,repository:"Abhijai10/Movie_Party",run_id:"1001",run_attempt:1};
  evidence.hosted=hostedEdit?hostedEdit(hosted):hosted;
  const physical={status:"passed",source_sha:source,version,protocol,artifacts:evidence.artifacts.map(({platform,artifact})=>({platform,name:artifact.name,sha256:artifact.sha256}))};
  evidence.physical_acceptance=physicalEdit?physicalEdit(physical):physical;
  const e=path.join(directory,"release-package-evidence.json"); fs.writeFileSync(e,JSON.stringify(evidence));
  await create({version,artifact,out:directory,key,"source-sha":source,protocol,evidence:e});
  const sums=[];
  for(const name of fs.readdirSync(directory))sums.push((await hashFile(path.join(directory,name))).sha256+"  "+name);
  fs.writeFileSync(path.join(directory,"SHA256SUMS"),sums.join("\n")+"\n");
  return {directory,source,version,protocol,publicKey,expectedPin:readPublicKey(publicKey).fingerprint,publicRelease:true};
}
afterEach(()=>{for(const d of roots.splice(0))fs.rmSync(d,{recursive:true,force:true});});
describe("complete candidate release gate (synthetic signed records only; no platform trust claim)",()=>{
  it("accepts exact two-platform owner-attested fixture and rejects wrong source or pin",async()=>{
    const f=await fixture();
    expect((await verifyCompleteCandidate(f)).source).toBe(source);
    await expect(verifyCompleteCandidate({...f,source:"a".repeat(40)})).rejects.toThrow(/identity/);
    await expect(verifyCompleteCandidate({...f,expectedPin:"b".repeat(64)})).rejects.toThrow(/authority/);
  });
  it.each([
    ["missing",()=>undefined],
    ["developer",q=>q.replace("|release|","|developer|")],
    ["wrong transport",q=>q.replace("|legacy-cli|","|w2-developer-candidate|")],
    ["unattested worktree",q=>q.replace("|tracked-clean-source|","|unattested-source|")],
  ])("refuses a locally signed or public qualification that is %s", async(_label,edit)=>{
    const f=await fixture({qualificationEdit:(p,q)=>p==="windows-x64"?edit(q):q});
    await expect(verifyCompleteCandidate(f)).rejects.toThrow(/qualification/);
    await expect(verifyCompleteCandidate({...f,publicRelease:false})).rejects.toThrow(/qualification/);
  });
  it("refuses missing peer artifact, unsigned code and old hosted evidence",async()=>{
    await expect(verifyCompleteCandidate(await fixture({missing:true}))).rejects.toThrow(/Both platform/);
    await expect(verifyCompleteCandidate(await fixture({unsigned:true}))).rejects.toThrow(/Platform trust/);
    await expect(verifyCompleteCandidate(await fixture({stale:true}))).rejects.toThrow(/hosted/);
  });
  it.each([
    ["macos-aarch64","truthy placeholder",()=>true],
    ["macos-aarch64","missing notice",c=>({...c,licenses:c.licenses.slice(1)})],
    ["macos-aarch64","repeated native",c=>({...c,native:[c.native[0],...c.native.slice(0,-1)]})],
    ["macos-aarch64","wrong architecture",c=>({...c,native:c.native.map((x,i)=>i?x:{...x,arch:"x64"})})],
    ["macos-aarch64","uninspected dependency graph",c=>({...c,native:c.native.map((x,i)=>i?x:{...x,dependencies:[]})})],
    ["macos-aarch64","unshipped sibling",c=>({...c,native:c.native.map((x,i)=>i?x:{...x,dependencies:[...x.dependencies,"@loader_path/other.dylib"]})})],
    ["macos-aarch64","unrecognized runpath",c=>({...c,native:c.native.map((x,i)=>i?x:{...x,runpaths:["/some/local/path"]})})],
    ["macos-aarch64","malformed license digest",c=>({...c,licenses:c.licenses.map((x,i)=>i?x:{...x,sha256:"missing"})})],
    ["windows-x64","empty object",()=>({})],
    ["windows-x64","different DLL",c=>({...c,dll:{...c.dll,sha256:"0".repeat(64)}})],
    ["windows-x64","invalid byte count",c=>({...c,dll:{...c.dll,size:0}})],
    ["windows-x64","different project notice",c=>({...c,notice:{...c.notice,sha256:"1".repeat(64)}})],
    ["windows-x64","truncated notice length",c=>({...c,notice:{...c.notice,size:c.notice.size-1}})]
  ])("refuses incomplete %s closure: %s",async(platform,_label,change)=>{
    const f=await fixture({closureEdit:(p,c)=>p===platform?change(c):c});
    await expect(verifyCompleteCandidate(f)).rejects.toThrow(/native closure evidence/);
  });
  it.each([
    ["status only",()=>({status:"passed"})],
    ["stale source",p=>({...p,source_sha:"0".repeat(40)})],
    ["different version",p=>({...p,version:"0.9.12"})],
    ["unknown protocol",p=>({...p,protocol:"9.0"})],
    ["one desktop",p=>({...p,artifacts:p.artifacts.slice(0,1)})],
    ["duplicate desktop",p=>({...p,artifacts:[p.artifacts[0],p.artifacts[0]]})],
    ["other package digest",p=>({...p,artifacts:p.artifacts.map((a,i)=>i?a:{...a,sha256:"f".repeat(64)})})],
    ["earlier package name",p=>({...p,artifacts:p.artifacts.map((a,i)=>i?a:{...a,name:"earlier.zip"})})]
  ])("refuses physical sign-off not bound to both current packages: %s",async(_label,edit)=>{
    const f=await fixture({physicalEdit:edit});
    await expect(verifyCompleteCandidate(f)).rejects.toThrow(/physical/);
  });
  it("permits a private local inspection without pretending there was a physical sign-off",async()=>{
    const f=await fixture({physicalEdit:()=>({status:"not-tested"})});
    await expect(verifyCompleteCandidate({...f,publicRelease:false})).resolves.toMatchObject({publicRelease:false});
    await expect(verifyCompleteCandidate(f)).rejects.toThrow(/physical/);
  });
  it("accepts a physical sign-off for both exact packages in either order",async()=>{
    const f=await fixture({physicalEdit:p=>({...p,artifacts:p.artifacts.toReversed()})});
    await expect(verifyCompleteCandidate(f)).resolves.toMatchObject({publicRelease:true});
  });
  it.each([
    ["missing run",h=>({...h,run_id:null})],
    ["empty run",h=>({...h,run_id:""})],
    ["zero run",h=>({...h,run_id:"0"})],
    ["ambiguous padded run",h=>({...h,run_id:"0012"})],
    ["unsafe numeric run",h=>({...h,run_id:Number.MAX_SAFE_INTEGER+1})],
    ["missing attempt",h=>({...h,run_attempt:null})],
    ["zero attempt",h=>({...h,run_attempt:0})],
    ["fractional attempt",h=>({...h,run_attempt:1.5})],
    ["other repository",h=>({...h,repository:"other/Movie_Party"})],
    ["non-successful run",h=>({...h,status:"pending"})]
  ])("refuses a non-identifying hosted receipt: %s",async(_label,change)=>{
    const f=await fixture({hostedEdit:change});
    await expect(verifyCompleteCandidate(f)).rejects.toThrow(/hosted/);
  });
  it("returns the exact attested public run/attempt without contacting GitHub",async()=>{
    const f=await fixture({hostedEdit:h=>({...h,run_id:1002,run_attempt:"2"})});
    await expect(verifyCompleteCandidate(f)).resolves.toMatchObject({hostedRun:{repository:"Abhijai10/Movie_Party",run_id:"1002",run_attempt:"2"}});
  });

  it("refuses extra files, tampered bound evidence and missing signature",async()=>{
    const f=await fixture(),extra=path.join(f.directory,"old.exe");
    fs.writeFileSync(extra,"stale"); await expect(verifyCompleteCandidate(f)).rejects.toThrow(/Unexpected/); fs.unlinkSync(extra);
    fs.appendFileSync(path.join(f.directory,"release-package-evidence.json")," ");
    await expect(verifyCompleteCandidate(f)).rejects.toThrow(/evidence/);
    fs.unlinkSync(path.join(f.directory,"release-manifest.sig"));await expect(verifyCompleteCandidate(f)).rejects.toThrow();
  });
  it("does not substitute a signed older target, another source or a different protocol",async()=>{
    const f=await fixture();
    await expect(verifyCompleteCandidate({...f,source:"1".repeat(40)})).rejects.toThrow(/identity mismatch/);
    await expect(verifyCompleteCandidate({...f,version:"0.9.14"})).rejects.toThrow(/identity mismatch/);
    await expect(verifyCompleteCandidate({...f,protocol:"2.0"})).rejects.toThrow(/Invalid exact identity/);
    await expect(verifyCompleteCandidate({...f,expectedPin:"0".repeat(64)})).rejects.toThrow(/authority/);
  });
  it("rejects an interrupted download and a same-size changed artifact before manual replacement",async()=>{
    const f=await fixture(), artifact=fs.readdirSync(f.directory).find(n=>n.endsWith(".app.zip"));
    const file=path.join(f.directory,artifact), original=fs.readFileSync(file);
    fs.writeFileSync(file,original.subarray(0,original.length-1));
    await expect(verifyCompleteCandidate(f)).rejects.toThrow();
    const changed=Buffer.from(original);changed[0]^=1;fs.writeFileSync(file,changed);
    await expect(verifyCompleteCandidate(f)).rejects.toThrow();
    fs.writeFileSync(file,original);
    await expect(verifyCompleteCandidate(f)).resolves.toMatchObject({source:f.source,version:f.version});
  });
  it("accepts the exact packaged phone resource set in either order",async()=>{
    await expect(verifyCompleteCandidate(await fixture({phoneEdit:(_,rows)=>rows.reverse()}))).resolves.toMatchObject({source});
  });
  for(const platform of ["macos-aarch64","windows-x64"]){
    for(const [description,change] of [
      ["missing resource",rows=>rows.slice(1)],
      ["repeated resource",rows=>[rows[0],rows[1],rows[0]]],
      ["unexpected name",rows=>[rows[0],rows[1],{...rows[2],name:"other.css"}]],
      ["stale hash",rows=>[rows[0],{...rows[1],sha256:"a".repeat(64)},rows[2]]],
      ["incorrect byte count",rows=>[{...rows[0],size:rows[0].size+1},...rows.slice(1)]],
    ]){
      it("refuses "+description+" for "+platform,async()=>{
        const f=await fixture({phoneEdit:(p,rows)=>p===platform?change(rows):rows});
        await expect(verifyCompleteCandidate(f)).rejects.toThrow(/phone resource/);
      });
    }
  }
  it("awaits nested inventory before concluding a candidate checksum set",async()=>{
    const f=await fixture(),n=path.join(f.directory,"a","b");fs.mkdirSync(n,{recursive:true});
    fs.writeFileSync(path.join(n,"owned.txt"),"nested");
    expect((await inventoryDirectory(f.directory)).some(i=>i.path==="a/b/owned.txt")).toBe(true);
    expect((await inventoryDirectory(f.directory,{recursive:false})).some(i=>i.path.startsWith("a/"))).toBe(false);
  });
  it("distinguishes real PE machine and DLL designation in bounded fixture",async()=>{
    const f=await fixture(),file=path.join(f.directory,"fixture.dll");
    const b=Buffer.alloc(256);b.write("MZ");b.writeUInt32LE(64,60);b.write("PE\x00\x00",64,"binary");
    b.writeUInt16LE(0x8664,68);b.writeUInt16LE(0x2000,86);b.writeUInt16LE(0x20b,88);fs.writeFileSync(file,b);
    expect(verifyX64PE(file,{dll:true}).length).toBe(256);
    expect(()=>verifyX64PE(file)).toThrow(/DLL/);
    b.writeUInt16LE(0xaa64,68);fs.writeFileSync(file,b);
    expect(()=>verifyX64PE(file,{dll:true})).toThrow(/architecture/);
  });
});
