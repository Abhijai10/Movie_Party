import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {fileURLToPath} from "node:url";
const root=fileURLToPath(new URL("../../../",import.meta.url));
const read=file=>JSON.parse(fs.readFileSync(path.join(root,file),"utf8"));
const conf=read("src-tauri/tauri.conf.json");
const capdir=path.join(root,"src-tauri/capabilities");
const capabilities=fs.readdirSync(capdir).filter(file=>file.endsWith(".json")).map(file=>read("src-tauri/capabilities/"+file));
// This tests the privileges granted by this product's checked-in policy. It is
// not a test of what a platform WebView/networking process could reach.
function checkDeclaration(config,caps){
 const app=config.app,security=app?.security;
 assert.equal(app.withGlobalTauri??false,false,"no global bridge declaration");
 assert.deepEqual(app.windows.map(w=>[w.label??"main",w.url??"index.html"]),[["main","index.html"]],"local main document only");
 assert.deepEqual(security.capabilities,["default"],"only reviewed main capability");
 assert.deepEqual(caps.map(c=>c.identifier),["default"],"no other capability");
 const c=caps[0];assert.equal(c.remote,undefined,"no remote pages with app privileges");
 assert.deepEqual(c.windows,["main"]);assert.equal(c.webviews,undefined);
 assert.deepEqual([...c.permissions].sort(),["core:default","core:window:allow-set-fullscreen"]);
 const csp=new Map();for(const line of security.csp.split(";").map(s=>s.trim()).filter(Boolean)){
   const [key,...tokens]=line.split(/\s+/);assert.equal(csp.has(key),false,"duplicate CSP directive");csp.set(key,tokens);
 }
 assert.deepEqual(csp.get("default-src"),["'self'"]);assert.deepEqual(csp.get("script-src"),["'self'"]);
 assert.deepEqual(csp.get("frame-src"),["http://127.0.0.1:*"],"only the existing loopback media bridge");
}
test("shipping desktop declares only its local privileged shell, not remote Cinema",()=>checkDeclaration(conf,capabilities));
const cases=[
 ["unreviewed frame directive",c=>{c.app.security.csp+=";frame-src https://example.invalid";}],
 ["broader frame origins",c=>{c.app.security.csp=c.app.security.csp.replace("frame-src http://127.0.0.1:*","frame-src https:");}],
 ["remote initial document",c=>{c.app.windows[0].url="https://example.invalid";}],
 ["extra privileged window",(_,cs)=>{cs[0].windows.push("unreviewed");}],
 ["remote capability data",(_,cs)=>{cs[0].remote={urls:["https://example.invalid"]};}],
 ["unreviewed privilege",(_,cs)=>{cs[0].permissions.push("unreviewed:operation");}],
 ["exposed global",c=>{c.app.withGlobalTauri=true;}]
];
for(const [description,update] of cases)test("rejects synthetic policy change: "+description,()=>{const c=structuredClone(conf),cs=structuredClone(capabilities);update(c,cs);assert.throws(()=>checkDeclaration(c,cs));});
