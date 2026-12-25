// Three independent rendered production hooks, owned simulated room signaling and actual WebRTC.
// Only generated media; every delivered ICE candidate is loopback and no STUN/TURN is configured.
// HTTP is fenced to the fixture by a local dropping proxy. No installed browser/profile or physical devices.
import assert from "node:assert/strict";
import path from "node:path";
import { createServer as tcpServer } from "node:net";
import { createServer as httpServer } from "node:http";
import { pathToFileURL } from "node:url";
import { writeFile } from "node:fs/promises";
import { createServer } from "vite";
const { chromium }=await import(pathToFileURL(process.env.MP_PLAYWRIGHT_MODULE).href);
const vite=await createServer({root:process.cwd(),configFile:false,envFile:false,cacheDir:path.join(process.env.TMPDIR,"vite-f-call"),clearScreen:false,logLevel:"error",server:{host:"127.0.0.1",port:0,hmr:false,watch:null}});
const bind=async server=>{await new Promise((r,j)=>{server.once("error",j);server.listen(0,"127.0.0.1",r)});return "http://127.0.0.1:"+server.address().port};
const deny=tcpServer(socket=>{socket.destroy();});
let deniedCanary=0;
const canary=httpServer((_req,res)=>{deniedCanary++;res.end("must not reach");});
let browser,context;
const timeSeries=[];
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
async function waitFor(fn,label,ms=20000){
  const end=Date.now()+ms;let value;
  while(Date.now()<end){value=await fn();if(value)return value;await sleep(125)}
  assert.fail("Timeout: "+label);
}
try {
  await vite.listen();
  const origin="http://127.0.0.1:"+vite.httpServer.address().port;
  const denyUrl=await bind(deny),canaryUrl=await bind(canary);
  // Additional process-local outbound deny, without disabling Chromium's own
  // sandbox. A separate owned loopback port is explicitly denied and
  // deliberately bypasses the HTTP proxy to prove the actual child boundary.
  const deniedPort=canary.address().port;
  const profile='(version 1)(allow default)(deny network-outbound)(allow network-outbound (remote ip "localhost:*"))(deny network-outbound (remote ip "localhost:'+deniedPort+'"))';
  const shellQuote=value=>"'"+value.replaceAll("'","'\"'\"'")+"'";
  const wrapper=path.join(process.env.TMPDIR,"owned-browser-outbound-deny.sh");
  await writeFile(wrapper,'#!/bin/sh\nexec /usr/bin/sandbox-exec -p '+shellQuote(profile)+' '+shellQuote(process.env.MP_CHROMIUM)+' "$@"\n',{mode:0o700});
  browser=await chromium.launch({headless:true,executablePath:wrapper,chromiumSandbox:true,args:[
    "--disable-background-networking","--disable-sync","--use-mock-keychain","--no-first-run",
    "--use-fake-device-for-media-stream","--use-fake-ui-for-media-stream","--mute-audio",
    "--autoplay-policy=no-user-gesture-required","--allow-loopback-in-peer-connection",
    "--disable-features=WebRtcHideLocalIpsWithMdns","--proxy-server="+denyUrl,
    "--proxy-bypass-list=<-loopback>;"+origin+";"+canaryUrl,"--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1","--disable-quic",
  ]});
  context=await browser.newContext({viewport:{width:1200,height:800},deviceScaleFactor:1.25});
  await context.grantPermissions(["microphone","camera"],{origin});
  // Only this exact owned denied canary is deliberately not route-aborted.
  await context.route("**/*",r=>r.request().url().startsWith(origin+"/")||r.request().url().startsWith(canaryUrl+"/")?r.continue():r.abort());
  await context.addInitScript(()=>{
    const pcs=[],captures=[],tracks=[],sources=[];
    Object.assign(window,{fProof:{pcs,captures,tracks,sources,filtered:0,accepted:0}});
    const Base=RTCPeerConnection;
    function loopback(candidate){
      const addr=candidate.split(/\s+/)[4];
      return addr==="127.0.0.1"||addr==="::1";
    }
    window.RTCPeerConnection=class extends Base{
      constructor(config){if(config?.iceServers?.length)throw Error("Unexpected STUN/TURN");super(config);this.fLoopbackReceived=0;pcs.push(this);}
      async addIceCandidate(c){if(c?.candidate){if(!loopback(c.candidate))throw Error("Non-loopback ICE reached actual browser");this.fLoopbackReceived++;}window.fProof.accepted++;return super.addIceCandidate(c);}
      async setRemoteDescription(s){for(const x of s.sdp?.split(/\r?\n/)??[]){if(!x.startsWith("a=candidate:"))continue;if(!loopback(x.slice(2)))throw Error("Non-loopback SDP reached actual browser");this.fLoopbackReceived++;}return super.setRemoteDescription(s);}
    };
    const trackFor=kind=>{
      if(kind==="audio"){
        const ctx=new AudioContext({sampleRate:48000}),osc=ctx.createOscillator(),gain=ctx.createGain(),dest=ctx.createMediaStreamDestination();
        osc.frequency.value=440;gain.gain.value=.08;osc.connect(gain).connect(dest);osc.start();void ctx.resume();
        const t=dest.stream.getAudioTracks()[0],stop=t.stop.bind(t);
        t.stop=()=>{stop();try{osc.stop()}catch{}void ctx.close().catch(()=>undefined)};
        return t;
      }
      const canvas=document.createElement("canvas");canvas.width=320;canvas.height=180;const ctx=canvas.getContext("2d");
      let n=0;const paint=()=>{ctx.fillStyle=n++%2?"#205070":"#803060";ctx.fillRect(0,0,320,180);ctx.fillStyle="#fff";ctx.fillRect(n%320,10,24,24)};
      paint();const timer=setInterval(paint,66);const t=canvas.captureStream(15).getVideoTracks()[0],stop=t.stop.bind(t);
      t.stop=()=>{clearInterval(timer);stop()};return t;
    };
    navigator.mediaDevices.getUserMedia=async constraints=>{
      captures.push({audio:!!constraints.audio,video:!!constraints.video,
        audioChoice:constraints.audio?.deviceId?.exact??null,videoChoice:constraints.video?.deviceId?.exact??null});
      const kinds=["audio","video"].filter(k=>constraints[k]);
      if(kinds.includes(window.fDenyKind)){window.fDenyKind=null;throw new DOMException("Owned denial fixture","NotAllowedError")}
      if(kinds.includes(window.fHoldKind)){
        window.fHoldKind=null;await new Promise(resolve=>{window.fRelease=resolve});
      }
      const generated=kinds.map(kind=>{
        if(kind===window.fEndKind){
          window.fEndKind=null;
          const generator=new MediaStreamTrackGenerator({kind}),writer=generator.writable.getWriter();
          const consumer=generator.clone();sources.push({kind,end:async()=>{await writer.close();writer.releaseLock();}});
          return consumer;
        }
        return trackFor(kind);
      });
      tracks.push(...generated);
      return new MediaStream(generated);
    };
    // The input labels/IDs are fixture-local; never enumerate owner's devices or trigger permissions.
    navigator.mediaDevices.enumerateDevices=async()=>[
      {kind:"audioinput",deviceId:"fixture-mic-a",label:"Synthetic mic A"},
      {kind:"audioinput",deviceId:"fixture-mic-b",label:"Synthetic mic B"},
      {kind:"videoinput",deviceId:"fixture-cam-a",label:"Synthetic camera A"},
      {kind:"videoinput",deviceId:"fixture-cam-b",label:"Synthetic camera B"},
      {kind:"audiooutput",deviceId:"",label:"System default"},
      {kind:"audiooutput",deviceId:"fixture-output-a",label:"Synthetic output A"},
      {kind:"audiooutput",deviceId:"fixture-output-b",label:"Synthetic output B"},
    ];
    window.fProof.sinkCalls=[];
    const sink=HTMLMediaElement.prototype.setSinkId;
    window.fProof.realSink=typeof sink==="function";
    if(typeof sink==="function")HTMLMediaElement.prototype.setSinkId=async function(id){
      window.fProof.sinkCalls.push({id,element:this});
      if(id==="fixture-output-b")throw new DOMException("Owned output refusal","NotAllowedError");
      if(id==="fixture-output-a"){this.dataset.fixtureSink=id;return;}
      delete this.dataset.fixtureSink;
      return sink.call(this,id);
    };
  });
  const pages=new Map(),errs=[];
  async function pageFor(side){
    const p=await context.newPage();pages.set(side,p);p.on("pageerror",e=>errs.push(e.message));
    await p.goto(origin+"/src/test-ui/m41f-call.html?side="+side);
    await p.waitForSelector("#proof",{state:"attached"});
    return p;
  }
  const host=await pageFor("host"),guest=await pageFor("guest");
  const canaryResult=await host.evaluate(async url=>{try{await fetch(url,{mode:"no-cors"});return false}catch{return true}},canaryUrl);
  assert(canaryResult&&deniedCanary===0,"Actual sandboxed browser reached denied owned loopback port");
  console.log("M41F browser outbound deny: owned fixture positive, directly attempted owned denied port zero requests, Chromium sandbox remains enabled.");
  const stage=(p,name)=>p.locator('[data-stage="'+name+'"]').evaluate(el=>el.click());
  const attr=(p,key,val)=>p.waitForSelector('#proof[data-'+key+'="'+val+'"]',{state:"attached",timeout:20000});
  async function activate(p){
    await p.getByRole("button",{name:"Start voice",exact:true}).click();await attr(p,"mic","true");
    await p.getByRole("button",{name:"Camera on",exact:true}).click();await attr(p,"cam","true");
  }
  const sample=async (p)=>p.evaluate(async()=>{
    const pairs=Array.from(document.querySelectorAll("#f-pairs [data-peer]")).map(el=>({id:el.dataset.peer,stream:el.dataset.stream,track:el.dataset.audioTrack,state:el.dataset.state,audio:Number(el.dataset.audio),video:Number(el.dataset.video)}));
    const pcs=await Promise.all(window.fProof.pcs.map(async(pc,index)=>{
      const rows=Array.from((await pc.getStats()).values()),inbound=rows.filter(x=>x.type==="inbound-rtp"),
        audio=inbound.find(x=>x.kind==="audio"),video=inbound.find(x=>x.kind==="video");
      const pair=pairs.find(x=>pc.getReceivers().some(r=>r.track?.id===x.track));
      const selected=rows.find(x=>x.type==="candidate-pair"&&x.state==="succeeded"&&x.nominated);
      const local=selected&&rows.find(x=>x.id===selected.localCandidateId),remote=selected&&rows.find(x=>x.id===selected.remoteCandidateId);
      const addressClass=addr=>!addr?"masked": /^127\.|^::ffff:127\.|^::1$|^0:0:0:0:0:0:0:1$/.test(addr)?"loopback":addr==="0.0.0.0"||addr==="::"?"wildcard":addr.endsWith(".local")?"mdns":"other";
      return {index,pair:pair?.id??null,state:pc.connectionState,
        tx:pc.getSenders().filter(x=>x.track&&x.track.readyState==="live").map(x=>x.track.kind),
        rx:pc.getReceivers().filter(x=>x.track&&x.track.readyState==="live").map(x=>x.track.kind),
        audioPackets:audio?.packetsReceived??0,audioEnergy:audio?.totalAudioEnergy??0,audioSamples:audio?.totalSamplesReceived??0,
        videoFrames:video?.framesDecoded??0,
        selected:!!selected,loopbackCandidatesAdmitted:pc.fLoopbackReceived,
        localClass:addressClass(local?.address),remoteClass:addressClass(remote?.address),
        localCandidateType:local?.candidateType??null,remoteCandidateType:remote?.candidateType??null,
        localNetworkType:local?.networkType??null,remoteNetworkType:remote?.networkType??null,
        loopback:selected?addressClass(local?.address)==="loopback"&&addressClass(remote?.address)==="loopback":null};
    }));
    return {pairs,pcs,active:pcs.filter(x=>x.state!=="closed"),
      inputs:window.fProof.captures.length,localTracks:window.fProof.tracks.filter(t=>t.readyState==="live").map(t=>t.kind),
      outputs:Array.from(document.querySelectorAll("audio")).map(a=>({track:a.srcObject?.getAudioTracks()?.[0]?.id??null,volume:a.volume,muted:a.muted,sink:a.dataset.fixtureSink??a.sinkId??null})),
      sinkSupported:window.fProof.realSink,signals:window.m41fFixture.counts()};
  });
  async function record(label){
    const rows={label,elapsedMs:Date.now()-start,participants:{}};
    for(const [id,p] of pages)rows.participants[id]=await sample(p);
    timeSeries.push(rows);return rows.participants;
  }
  async function media(p,count){
    let last;
    try{return await waitFor(async()=>{
      const s=await sample(p);last=s;
      if(s.active.length!==count||s.pairs.length!==count||s.outputs.length!==count)return null;
      if(!s.active.every(x=>x.state==="connected"&&x.pair&&x.tx.length===2&&x.rx.length===2&&x.audioPackets>0&&x.audioEnergy>0&&x.videoFrames>0&&x.selected&&x.loopbackCandidatesAdmitted>0&&x.localClass==="loopback"&&(x.remoteClass==="loopback"||x.remoteClass==="masked")))return null;
      if(s.outputs.some(x=>!x.track)||new Set(s.outputs.map(x=>x.track)).size!==count)return null;
      return s;
    },"actual two-way audio energy and decoded video, scoped to loopback");}
    catch(e){console.error("Synthetic safe failure snapshot",JSON.stringify(last));throw e;}
  }
  const start=Date.now();
  for(const p of [host,guest])await stage(p,"connect");
  for(const p of [host,guest])await attr(p,"state","connected");
  for(const p of [host,guest])await activate(p);
  const firstHost=await media(host,1),firstGuest=await media(guest,1);
  await record("two connected");
  await sleep(1500);
  const advanced=await record("two sustained");
  assert(advanced.host.active[0].audioEnergy>firstHost.active[0].audioEnergy&&advanced.host.active[0].videoFrames>firstHost.active[0].videoFrames);
  assert(advanced.guest.active[0].audioEnergy>firstGuest.active[0].audioEnergy&&advanced.guest.active[0].videoFrames>firstGuest.active[0].videoFrames);
  const third=await pageFor("third");await stage(third,"connect");await attr(third,"state","connected");await activate(third);
  const late=await media(host,2);await media(guest,1);await media(third,1);
  assert(late.active.some(x=>x.index===firstHost.active[0].index&&x.pair==="guest"),"Late join reset healthy guest");
  assert.equal((await sample(guest)).active[0].index,firstGuest.active[0].index);
  await record("third late joined: host two pairs, each guest one");
  await sleep(2000);await record("all sustained");
  for(const name of ["READY","CINEMA","buffer","pause","replace","degrade","recover","LOBBY"]){
    for(const p of [host,guest,third])await stage(p,name);
    const h=await media(host,2),g=await media(guest,1),t=await media(third,1);
    assert.deepEqual(h.active.map(x=>x.index),late.active.map(x=>x.index));assert.equal(g.active[0].index,firstGuest.active[0].index);
    assert.equal(t.inputs,2);
  }
  await record("navigation, media source replacement and synthetic network state changes");
  const before=await sample(host);await stage(third,"leave");
  await media(host,1);await media(guest,1);await record("third left; unaffected guest remains");
  await stage(third,"rejoin");await attr(third,"state","connected");await activate(third);await media(host,2);await media(guest,1);await media(third,1);
  assert.equal((await sample(host)).active.find(x=>x.pair==="guest").index,before.active.find(x=>x.pair==="guest").index);
  await third.evaluate(()=>window.m41fFixture.oldSignals());await sleep(1000);await media(host,2);await record("third rejoin and old signals replay");
  assert.deepEqual(errs,[]);
  console.log("M41F actual synthetic WebRTC three renderer star, per-peer energy/frame/identity, navigation, replacement and one-peer leave/rejoin passed.");
}finally{
  await writeFile(process.env.MP_F_SERIES,JSON.stringify(timeSeries,null,2)+"\n");
  await browser?.close();await vite.close();deny.close();canary.close();
}
