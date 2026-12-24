#!/usr/bin/env node
// One exact version/protocol gate across desktop, companion and installer inputs.
import fs from "node:fs";
import path from "node:path";
import {fileURLToPath} from "node:url";
const root=fileURLToPath(new URL("../../",import.meta.url));
const read=(p)=>fs.readFileSync(path.join(root,p),"utf8");
const json=(p)=>JSON.parse(read(p)).version;
const cargo=(p)=>read(p).match(/^version\s*=\s*"([^"]+)"/m)?.[1];
const lock=read("Cargo.lock");
function lockVersion(name){
  const block=lock.split("[[package]]").find(p=>p.includes('name = "'+name+'"'));
  return block?.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
}
const entries={
  "package.json":json("package.json"),
  "src-tauri/tauri.conf.json":json("src-tauri/tauri.conf.json"),
  "src-tauri/Cargo.toml":cargo("src-tauri/Cargo.toml"),
  "companion-host/Cargo.toml":cargo("companion-host/Cargo.toml"),
  "Cargo.lock (desktop)":lockVersion("movie-party"),
  "Cargo.lock (companion)":lockVersion("movie-party-companion-host"),
  "extension/manifest.json":json("extension/manifest.json"),
};
const version=entries["package.json"];
if(!/^\d+\.\d+\.\d+$/.test(version)) throw Error("Invalid version");
for(const [key,value] of Object.entries(entries)){
  console.log(key,value);
  if(value!==version) throw Error("Version mismatch: "+key);
}
const main=read("src-tauri/src/lib.rs"), envelope=read("src-tauri/src/protocol/mod.rs");
function protocol(source,constant) {
  const result=source.match(new RegExp("^pub const "+constant+": u16 = (\\d+);","m"));
  if(!result) throw Error("Missing "+constant);
  return Number(result[1]);
}
const major=protocol(main,"PROTOCOL_MAJOR"),minor=protocol(main,"PROTOCOL_MINOR");
if(major!==protocol(envelope,"ENVELOPE_V_MAJOR")||minor!==protocol(envelope,"ENVELOPE_V_MINOR"))
  throw Error("Invitation and envelope protocol versions differ");
console.log("VERSION_PROTOCOL_OK",version,major+"."+minor);
