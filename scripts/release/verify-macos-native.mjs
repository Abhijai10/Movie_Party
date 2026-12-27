#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import {spawnSync} from "node:child_process";
import {fileURLToPath} from "node:url";
import {hashFile} from "./manifest.mjs";

// The exact supported build closure and associated redistribution notices.
// Do not silently accept extra dylibs or unresolved names from a build machine.
export const RUNTIME_LIBRARIES = Object.freeze([
  "libmpv.dylib","libass.9.dylib","libavcodec.62.dylib","libavfilter.11.dylib",
  "libavformat.62.dylib","libavutil.60.dylib","libplacebo.360.dylib",
  "libswresample.6.dylib","libswscale.9.dylib","libharfbuzz.0.dylib",
  "libfreetype.6.dylib","libfribidi.0.dylib","libpng16.16.dylib",
]);
export const LICENSE_FILES=Object.freeze(["LICENSE.ffmpeg.txt","LICENSE.freetype.txt",
  "LICENSE.fribidi.txt","LICENSE.harfbuzz.txt","LICENSE.libass.txt","LICENSE.libplacebo.txt",
  "LICENSE.libpng.txt","LICENSE.mpv.txt","NOTICE.txt"]);
const allowedSystem=(p)=>p.startsWith("/usr/lib/")||p.startsWith("/System/Library/Frameworks/");
const allowedRunpath=(p)=>p==="/usr/lib/swift" || p==="@loader_path";
function fail(s){throw Error(s);}
function run(name,args){
  const r=spawnSync(name,args,{encoding:"utf8"});
  if(r.status!==0||r.error)fail(name+" verification failed: "+(r.stderr||r.error?.message||r.stdout));
  return r.stdout;
}
function regular(file){
  const s=fs.lstatSync(file);
  if(!s.isFile()||s.isSymbolicLink()||s.size===0) fail("Missing/empty/nonregular native material: "+file);
}
export function nativeInspection(file){
  const deps=run("otool",["-L",file]).split(/\r?\n/).slice(1).filter(Boolean).map(line=>{
    const m=line.trim().match(/^(.*?) \(compatibility version /);
    if(!m)fail("Unrecognized otool dependency record: "+line);
    return m[1];
  });
  if(!deps.length)fail("No dylib install name/dependencies: "+file);
  const commands=run("otool",["-l",file]).split(/\r?\n/);
  const rpaths=[];
  for(let i=0;i<commands.length;i++){
    if(commands[i].trim()!=="cmd LC_RPATH")continue;
    const record=commands.slice(i+1,i+5).find(line=>line.trim().startsWith("path "));
    const match=record?.trim().match(/^path (.*?) \(offset \d+\)$/);
    if(!match)fail("Unrecognized LC_RPATH: "+file);
    rpaths.push(match[1]);
  }
  run("codesign",["--verify","--strict",file]);
  return {arch:run("lipo",["-archs",file]).trim(),deps,rpaths};
}
function checkNativeLinks(name, arch, deps, rpaths) {
  if (arch!=="arm64") fail("Wrong dylib architecture for "+name+": "+arch);
  if (!Array.isArray(deps)||deps[0]!=="@loader_path/"+name) fail("Wrong install name for "+name);
  for(const dep of deps){
    if(typeof dep!=="string") fail("Invalid dependency record for "+name);
    if(dep.startsWith("@loader_path/")){
      if(!RUNTIME_LIBRARIES.includes(dep.slice("@loader_path/".length)))fail("Unbundled loader dependency "+name+" -> "+dep);
    } else if(!allowedSystem(dep))fail("Nonportable dependency "+name+" -> "+dep);
  }
  if(!Array.isArray(rpaths))fail("Missing runpath list for "+name);
  for(const runpath of rpaths) if(!allowedRunpath(runpath))fail("Nonportable runpath "+name+" -> "+runpath);
}
// Validate the offline inspector's signed inventory without opening any path from evidence.
export function checkMacInspectionRecord(record) {
  const validDigest=x=>typeof x?.sha256==="string"&&/^[0-9a-f]{64}$/.test(x.sha256)&&Number.isSafeInteger(x.size)&&x.size>0;
  const exact=(records,names)=>Array.isArray(records)&&records.length===names.length&&names.every(n=>records.some(r=>r?.name===n&&validDigest(r)));
  if(record?.architecture!=="arm64"||!exact(record.native,RUNTIME_LIBRARIES)||!exact(record.licenses,LICENSE_FILES))
    fail("Incomplete native/notice inventory");
  for(const x of record.native) checkNativeLinks(x.name,x.arch,x.dependencies,x.runpaths);
}
export async function verifyNativeRuntime(runtime,{inspect=nativeInspection}={}){
  const files=fs.readdirSync(runtime).filter(n=>n.endsWith(".dylib")).sort();
  const expected=[...RUNTIME_LIBRARIES].sort();
  if(JSON.stringify(files)!==JSON.stringify(expected))fail("Native runtime inventory does not match the declared closure");
  const entries=[];
  for(const name of expected){
    const file=path.join(runtime,name);
    regular(file);
    const {arch,deps,rpaths}=inspect(file);
    checkNativeLinks(name,arch,deps,rpaths);
    entries.push({name,arch,dependencies:deps,runpaths:rpaths,...await hashFile(file)});
  }
  const licenses=[];
  for(const name of LICENSE_FILES){
    const file=path.join(runtime,"licenses",name); regular(file); licenses.push({name,...await hashFile(file)});
  }
  return {architecture:"arm64",native:entries,licenses};
}
if(process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{
    if(process.argv.length!==3) fail("usage: verify-macos-native.mjs <runtime-directory>");
    if(process.platform!=="darwin")fail("Native closure verification requires macOS tools");
    const report=await verifyNativeRuntime(path.resolve(process.argv[2]));
    console.log(JSON.stringify(report,null,2));
  }catch(error){console.error("native closure:",error.message); process.exitCode=1;}
}
