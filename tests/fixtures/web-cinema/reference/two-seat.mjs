// Explicit local-only rehearsal. No production route, remote pages or real credentials.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import {fileURLToPath,pathToFileURL} from "node:url";
import {performance} from "node:perf_hooks";
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {observeNative} from "./native-observation.mjs";
const base=path.dirname(fileURLToPath(import.meta.url)),repo=path.resolve(base,"../../../..");
const player=fs.readFileSync(path.join(base,"player.html"),"utf8"),top=fs.readFileSync(path.join(base,"room.html"),"utf8");
const [mode,boundRoom,boundSha]=process.argv.slice(2);
const native=mode==="--native-room";
const media=native?{file:"movie_party_test_with_audio_320x240.webm",url:"/owned.webm",type:"video/webm",title:"owned-checkerboard",edition:"silent-webm-4s"}:{file:"movie_party_test_320x240.mp4",url:"/silent.mp4",type:"video/mp4",title:"owned-bars",edition:"silent-3s"};
const bytes=fs.readFileSync(path.join(repo,"src-tauri/tests/fixtures",media.file));
assert.ok(mode===undefined||(native&&process.argv.length===5&&/^[0-9a-f]{64}$/.test(boundRoom)&&boundSha===createHash("sha256").update(bytes).digest("hex")),"Only the exact owned fixture can participate");
const moduleFile=fs.readFileSync(path.join(base,"owned-surface.mjs"));
const {chromium}=await import(process.env.REFERENCE_PLAYWRIGHT?pathToFileURL(process.env.REFERENCE_PLAYWRIGHT).href:"playwright");
const servers=[],contexts=[],foreign=[],errors=[],checks={};let browser,stage,room;
async function serve(handler){const s=http.createServer(handler);servers.push(s);await new Promise(r=>s.listen(0,"127.0.0.1",r));return "http://127.0.0.1:"+s.address().port;}
const html=(document,config)=>'<script id="config" type="application/json">'+JSON.stringify(config)+'</script>'+document;
const localCsp=(frame,ancestor)=>"default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'unsafe-inline'; media-src 'self'; connect-src 'none'; frame-src "+frame+"; frame-ancestors "+ancestor+"; object-src 'none'; base-uri 'none'; form-action 'none'";
try{
stage=await serve((q,r)=>{if(q.url==="/player"){r.writeHead(200,{"content-type":"text/html","content-security-policy":localCsp("'none'",room)});r.end(html(player,{top:room,media}));}
 else if(q.url===media.url){const range=/^bytes=(\d+)-(\d*)$/.exec(q.headers.range??"");const start=range?Number(range[1]):0,end=range&&range[2]?Math.min(Number(range[2]),bytes.length-1):bytes.length-1;
 if(start>end){r.writeHead(416);return r.end();}r.writeHead(range?206:200,{"content-type":media.type,"content-length":end-start+1,"accept-ranges":"bytes",...(range?{"content-range":`bytes ${start}-${end}/${bytes.length}`}:{})});r.end(bytes.subarray(start,end+1));}else{r.writeHead(404);r.end();}});
room=await serve((q,r)=>{if(q.url==="/"){r.writeHead(200,{"content-type":"text/html","content-security-policy":localCsp(stage,"'none'")});r.end(html(top,{origin:stage,title:media.title,edition:media.edition,boundRoom:native?boundRoom:"fixture-pair"}));}
 else if(q.url==="/adapter.mjs"){r.writeHead(200,{"content-type":"text/javascript"});r.end(moduleFile);}else{r.writeHead(404);r.end();}});
browser=await chromium.launch({...(process.env.REFERENCE_CHROMIUM?{executablePath:process.env.REFERENCE_CHROMIUM}:{}),headless:true,chromiumSandbox:true,args:["--disable-background-networking","--disable-sync","--use-mock-keychain"]});
for(const width of [480,1000]){
 const c=await browser.newContext({viewport:{width,height:600},serviceWorkers:"block"});contexts.push(c);
 await c.route("**/*",r=>[stage,room].includes(new URL(r.request().url()).origin)?r.continue():(foreign.push(r.request().url()),r.abort()));
}
const seats=await Promise.all(contexts.map(c=>c.newPage()));for(const p of seats)p.on("pageerror",e=>errors.push(String(e)));
const until=(p,expected)=>p.waitForFunction(x=>window.rehearsal?.view().status===x,expected,{timeout:8000});
const view=p=>p.evaluate(()=>window.rehearsal.view());const begun=performance.now();
await Promise.all(seats.map(async p=>{await p.goto(room);await until(p,"ready");}));
checks.independentReadyMs=Math.round(performance.now()-begun);const ready=await Promise.all(seats.map(view));assert.notEqual(ready[0].context.lease,ready[1].context.lease);
for(const p of seats){
 const rect=await p.evaluate(()=>{const r=e=>{const b=document.querySelector(e).getBoundingClientRect();return [b.top,b.bottom]};return {top:r("header"),video:r("iframe"),dock:r("aside")};});
 assert.ok(rect.top[1]<=rect.video[0]+1&&rect.video[1]<=rect.dock[0]+1);await p.getByRole("textbox").fill("fixture chat");await p.getByRole("button",{name:"Call controls",exact:true}).click();await p.getByRole("button",{name:"Call controls open"}).waitFor();
}
async function both(action,target=0){const sent=await Promise.all(seats.map(p=>p.evaluate(([a,t])=>window.rehearsal.send(a,t),[action,target])));assert.deepEqual(sent,[true,true]);await Promise.all(seats.map(p=>until(p,action+"-confirmed")));return Promise.all(seats.map(view));}
if(native){await observeNative({room:boundRoom,sha:boundSha,seats,view,both});assert.deepEqual(foreign,[]);assert.deepEqual(errors,[]);}
else{
const started=await both("play");assert.ok(started.every(s=>s.obs.position>0&&s.obs.frames>0));
checks.playObserved=started.map(s=>({mediaSeconds:s.obs.position,presentedFrames:s.obs.frames}));
const held=await both("pause");checks.pausedPositions=held.map(s=>s.obs.position);
const sought=await both("seek",1.2);checks.seekErrorsMs=sought.map(s=>Math.round(1000*Math.abs(s.obs.position-1.2)));assert.ok(Math.max(...checks.seekErrorsMs)<120);
const advanced=await both("play");checks.observedHostGuestSeparationMs=Math.round(Math.abs(advanced[0].obs.position-advanced[1].obs.position)*1000);
await Promise.all(seats.map(p=>until(p,"ended")));
for(const p of seats){await p.getByRole("button",{name:"Privacy"}).click();assert.equal(await p.locator("iframe").count(),0);assert.equal(await p.getByRole("textbox").inputValue(),"fixture chat");assert.equal((await view(p)).status,"disposed");await p.evaluate(()=>window.rehearsal.mount());await until(p,"ready");}
const reopened=await Promise.all(seats.map(view));assert.ok(reopened.every((s,i)=>s.context.revision===2&&s.context.lease!==ready[i].context.lease));
assert.deepEqual(foreign,[]);assert.deepEqual(errors,[]);console.log(JSON.stringify({type:"owned-two-viewer-reference",checks,viewportWidths:[480,1000],privacyDisposesBoth:true,externalRequests:0,pageErrors:0,actualTauriRoom:false,liveProvider:false,Windows:false},null,2));
}
}finally{await Promise.all(contexts.map(c=>c.close()));await browser?.close();await Promise.all(servers.map(s=>new Promise(r=>s.close(r))));}
