#!/usr/bin/env node
// Offline, read-only promotion gate. No GitHub write operation exists here.
// The signed evidence is an owner attestation, not a substitute for real
// platform inspection / hosted receipts / physical acceptance.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { hashFile, readPublicKey, verifyRelease } from "./manifest.mjs";
import {checkMacInspectionRecord} from "./verify-macos-native.mjs";
import {expectedBuildQualification} from "./build-qualification.mjs";
const RELEASE_REPOSITORY="Abhijai10/Movie_Party";
const PIN="f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9";
const requiredPlatforms=["macos-aarch64","windows-x64"];
const regular=(file)=>fs.lstatSync(file).isFile();
function requireCheck(ok,description){if(!ok)throw Error(description);}
const exactName=(p,v,s)=>"Movie-Party-v"+v+"-"+s.slice(0,12)+"-"+p+(p==="macos-aarch64"?".app.zip":"-setup.exe");
export async function verifyCompleteCandidate({directory,source,version,protocol,publicKey,expectedPin=PIN,publicRelease=false}){
  requireCheck(/^[0-9a-f]{40}$/.test(source)&&/^\d+\.\d+\.\d+$/.test(version)&&protocol==="1.0","Invalid exact identity");
  requireCheck(readPublicKey(publicKey).fingerprint===expectedPin,"Unexpected release key authority");
  const at=n=>path.join(directory,n), metadata=["release-manifest.json","release-manifest.sig","release-package-evidence.json","SHA256SUMS"];
  for(const n of metadata)requireCheck(regular(at(n)),"Metadata must be regular: "+n);
  const {manifest}=await verifyRelease({manifestPath:at(metadata[0]),signaturePath:at(metadata[1]),publicKeyPath:publicKey,assetsDir:directory,log:()=>{}});
  requireCheck(manifest.version===version&&manifest.source_sha===source&&manifest.protocol===protocol&&manifest.package_evidence_sha256,"Exact signed manifest identity mismatch");
  requireCheck(manifest.artifacts.length===2,"Both platform artifacts are required");
  const names=requiredPlatforms.map(p=>exactName(p,version,source));
  const expected=[...names,...metadata].sort();
  requireCheck(JSON.stringify(fs.readdirSync(directory).sort())===JSON.stringify(expected),"Unexpected/missing candidate files");
  const sums=new Map();
  for(const line of fs.readFileSync(at("SHA256SUMS"),"utf8").trim().split(/\r?\n/)){
    const match=/^([0-9a-f]{64})  ([A-Za-z0-9._-]+)$/.exec(line);
    requireCheck(match&&!sums.has(match[2]),"Malformed or duplicate checksums");
    sums.set(match[2],match[1]);
  }
  const hashed=expected.filter(n=>n!=="SHA256SUMS");
  requireCheck(sums.size===hashed.length,"Incomplete checksum inventory");
  for(const n of hashed)requireCheck(regular(at(n))&&(await hashFile(at(n))).sha256===sums.get(n),"Checksum mismatch: "+n);
  const evidence=JSON.parse(fs.readFileSync(at(metadata[2]),"utf8"));
  requireCheck(evidence.source_sha===source&&evidence.version===version&&evidence.protocol===protocol&&evidence.artifacts?.length===2,"Package evidence identity mismatch");
  // Compare evidence from each platform's package inspection to this trusted
  // source checkout. Never resolve a file path supplied by package evidence.
  const expectedPhone = await Promise.all(["index.html","app.js","styles.css"].map(async name=>({
    name,...await hashFile(new URL("../../src-tauri/mobile-web/"+name,import.meta.url))
  })));
  for(const platform of requiredPlatforms){
    const item=evidence.artifacts.find(a=>a.platform===platform), art=manifest.artifacts.find(a=>a.platform===platform);
    requireCheck(item&&art&&art.name===exactName(platform,version,source)&&item.artifact?.name===art.name&&item.artifact.sha256===art.sha256&&item.artifact.size===art.size,"Package/artifact mismatch: "+platform);
    const phone=item.phone_remote;
    requireCheck(Array.isArray(phone)&&phone.length===expectedPhone.length&&expectedPhone.every(expected=>
      phone.some(found=>found?.name===expected.name&&found.sha256===expected.sha256&&found.size===expected.size)
    ),"Missing or mismatched phone resource evidence: "+platform);
    requireCheck(item.verification==="native-inspected"&&item.embedded_identity==="MP_BUILD_IDENTITY_V1|"+source+"|"+version+"|"+protocol+"|"&&
      item.architecture===(platform==="macos-aarch64"?"arm64":"x64")&&item.deep_link===true&&
      item.licensing_verified===true,"Missing native/resource/license evidence: "+platform);
    requireCheck(item.embedded_qualification===expectedBuildQualification(platform,source,version),
      "Missing or conflicting exact binary release qualification: "+platform);
    try {
      if(platform==="macos-aarch64") checkMacInspectionRecord(item.native_closure);
      else {
        const c=item.native_closure, pin=JSON.parse(fs.readFileSync(new URL("./windows-lgpl-pin.json",import.meta.url),"utf8"));
        const notice=await hashFile(new URL("../../src-tauri/third-party/THIRD_PARTY_NOTICES.md",import.meta.url));
        requireCheck(c?.dll?.sha256===pin.payload_sha256["libmpv-2.dll"]&&Number.isSafeInteger(c.dll.size)&&c.dll.size>0&&
          c?.notice?.sha256===notice.sha256&&c.notice.size===notice.size,"Windows DLL or notices mismatch");
      }
    } catch(err) { throw Error("Invalid native closure evidence: "+platform+": "+err.message); }
    if(publicRelease)requireCheck(platform==="macos-aarch64"?
      item.signature_status==="developer-id"&&item.notarization==="verified":item.signature_status==="authenticode-valid",
      "Platform trust gate not passed: "+platform);
  }
  let hostedRun;
  if(publicRelease){
    const h=evidence.hosted;
    const positiveId=x=>typeof x==="number"?Number.isSafeInteger(x)&&x>0:typeof x==="string"&&/^[1-9][0-9]{0,19}$/.test(x);
    requireCheck(h?.source_sha===source&&h.status==="passed"&&typeof h.repository==="string"&&
      h.repository.toLowerCase()===RELEASE_REPOSITORY.toLowerCase()&&positiveId(h.run_id)&&positiveId(h.run_attempt),
      "Exact hosted repository, source, run ID and attempt required for public release");
    hostedRun={repository:RELEASE_REPOSITORY,run_id:String(h.run_id),run_attempt:String(h.run_attempt)};

    // The signed evidence is an owner's attestation, not a claim that this offline
    // process saw a device. Re-signing/rebuilding either artifact requires new sign-off.
    const physical=evidence.physical_acceptance, receipts=physical?.artifacts;
    requireCheck(physical?.status==="passed"&&physical.source_sha===source&&physical.version===version&&physical.protocol===protocol&&
      Array.isArray(receipts)&&receipts.length===requiredPlatforms.length&&manifest.artifacts.every(a=>
        receipts.some(r=>r?.platform===a.platform&&r.name===a.name&&r.sha256===a.sha256)
      ),"Exact physical acceptance for both current package digests required for public release");
  }
  return {source,version,protocol,digests:Object.fromEntries(sums),publicRelease,...(hostedRun?{hostedRun}:{})};
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{
    const args=process.argv.slice(2);
    if(args.length!==2)throw Error("usage: verify-complete-candidate.mjs <immutable-candidate-dir> <vX.Y.Z>");
    const [directory,tag]=args;
    requireCheck(/^v\d+\.\d+\.\d+$/.test(tag),"Exact release tag required");
    const run=(...a)=>{const r=spawnSync("git",a,{encoding:"utf8"});requireCheck(r.status===0,"Git identity verification failed");return r.stdout.trim();};
    const source=run("rev-parse",tag+"^{commit}");
    requireCheck(source===run("rev-parse","HEAD")&&!run("status","--porcelain","--untracked-files=no"),"Tag and clean checked-out source must match");
    console.log(await verifyCompleteCandidate({directory:path.resolve(directory),source,version:tag.slice(1),protocol:"1.0",
      publicKey:fileURLToPath(new URL("../../docs/release-public-key.json",import.meta.url)),publicRelease:true}));
    console.log("OFFLINE_PUBLIC_PROMOTION_PREFLIGHT_PASSED; no publication or remote write performed; explicit owner review still required");
  }catch(err){console.error("HOLD:",err.message);process.exitCode=1;}
}
