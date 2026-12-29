#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import {fileURLToPath} from "node:url";
import {hashFile} from "./manifest.mjs";
import {inspectBuildQualification} from "./build-qualification.mjs";
export function verifyX64PE(file,{dll=false}={}){
  const b=fs.readFileSync(file);
  if(b.length<256||b.toString("ascii",0,2)!=="MZ") throw Error("Invalid PE DOS header");
  const off=b.readUInt32LE(60);
  if(off<64||off+26>b.length||b.toString("binary",off,off+4)!=="PE\x00\x00"||b.readUInt16LE(off+4)!==0x8664||
    b.readUInt16LE(off+24)!==0x20b||Boolean(b.readUInt16LE(off+22)&0x2000)!==dll)
    throw Error("Wrong PE architecture or DLL/executable type: "+file);
  return b;
}
export async function inspectWindows({app,dll,installer,source,version,notices,signature}){
  const binary=verifyX64PE(app); verifyX64PE(dll,{dll:true});
  // NSIS's launcher may itself be x86, installing an x64 payload.
  const marker="MP_BUILD_IDENTITY_V1|"+source+"|"+version+"|1.0|";
  if(!binary.includes(Buffer.from(marker)))throw Error("Windows app identity mismatch");
  const qualification=inspectBuildQualification(binary,"windows-x64",source,version);
  if(!binary.includes(Buffer.from("movieparty"))) throw Error("Deep-link scheme absent from built Windows application");
  const phone=[];
  for(const name of ["index.html","app.js","styles.css"]){
    const file=fileURLToPath(new URL("../../src-tauri/mobile-web/"+name,import.meta.url));
    if(!binary.includes(fs.readFileSync(file)))throw Error("Windows phone remote resource absent: "+name);
    phone.push({name,...await hashFile(file)});
  }
  if(!fs.lstatSync(notices).isFile() || !fs.readFileSync(notices,"utf8").includes("FFmpeg"))throw Error("Third-party notices missing");
  return {verification:"native-inspected",architecture:"x64",embedded_identity:marker,embedded_qualification:qualification,signature_status:signature,
    deep_link:true,phone_remote:phone,native_closure:{dll:await hashFile(dll),notice:await hashFile(notices)},
    licensing_verified:false,artifact:await hashFile(installer)};
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{
    const args=process.argv.slice(2);
    if(args[0]==="--dll"&&args.length===2){verifyX64PE(args[1],{dll:true});console.log("WINDOWS_PE_X64_DLL_OK");}
    else if(args[0]==="--inspect"&&args.length===9){
      const [,app,dll,installer,source,version,notices,signature,report]=args;
      fs.writeFileSync(report,JSON.stringify(await inspectWindows({app,dll,installer,source,version,notices,signature}),null,2)+"\n",{flag:"wx"});
    }else throw Error("Invalid Windows inspection arguments");
  }catch(err){console.error(err.message);process.exitCode=1;}
}
