
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, readFile, realpath, writeFile } from "node:fs/promises";
import { createServer as createHttpServer } from "node:http";
import { createServer as createTcpServer } from "node:net";
import path from "node:path";
import os from "node:os";
import { pathToFileURL } from "node:url";
import { createServer } from "vite";
import {
  allocateVisualProfile, cleanupVisualSteps, retireVisualBrowser,
  visualWorkWithCleanup, watchBrowser,
} from "./lib/m31b-visual-lifecycle.mjs";
import { connectVisualPipe } from "./lib/m31b-cdp-pipe.mjs";

const windows = [
  [900, 600, 1], [960, 600, 1], [1024, 768, 1], [1280, 800, 1],
  [1440, 900, 1], [1920, 1080, 1], [1024, 640, 1.25], [900, 600, 1.5],
];
const ownFixture = (view) => "m31b.html?view=" + view;
const scenes = [
  ["home", "home.html", "[data-testid=home-screen]"],
  ["first", ownFixture("first"), "[data-testid=first-run]"],
  ["tailscale", ownFixture("tailscale") + "&error=1", "[data-testid=tailscale-setup]"],
  ["friends", "friends.html", "[data-testid=friends-screen]"],
  ["watchlist", "watchlist.html", ".wl-screen"],
  ["discover", "discover.html", ".ds-shell"],
  ["schedule", ownFixture("schedule"), "[data-testid=schedule-screen]"],
  ["create", "create.html?long=1", "[data-testid=upload-pick-btn]"],
  ["provider", "provider-content.html?theme-fixture=1", ".provider-chooser"],
  ["direct", "create.html?direct=1", ".create-shell"],
  ["join", "join.html", "[data-testid=join-code-input]"],
  ["lobby", ownFixture("lobby"), ".lobby-screen"],
  ["ready", ownFixture("ready"), "[data-testid=ready-back-btn]"],
  ["cinema", ownFixture("cinema"), ".reconnect-overlay"],
  ["settings", ownFixture("settings"), "[data-testid=settings-general]"],
  ["playback-settings", "playback-personalization.html", "[data-testid=settings-playback-advanced]"],
  ["end", ownFixture("end"), "[role=dialog]"],
  ["invite", ownFixture("invite"), "[role=dialog]"],
  ["error", ownFixture("error"), "[data-testid=error-screen]"],
  ["loading", ownFixture("loading"), "[aria-labelledby=loading-title]"],
];
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const wait = async (work, label) => {
  for (let i = 0; i < 100; i++) {
    const value = await work();
    if (value) return value;
    await sleep(100);
  }
  throw new Error("Timed out: " + label);
};

async function bindOwned(server) {
  await new Promise((done, fail) => {
    server.once("error", fail);
    server.listen(0, "127.0.0.1", done);
  });
  const address = server.address();
  assert(address && typeof address !== "string");
  return "http://127.0.0.1:" + address.port;
}

async function matrix(chromePath, destination) {
  const profile = await allocateVisualProfile();
  let server, http, deny, canary, watched, control;
  let stage = "start isolated Vite listener";
  let chromiumStderr = "";
  const records = [];
  await visualWorkWithCleanup(async () => {
    server = await createServer({
      configFile: false, envFile: false, clearScreen: false,
      server: { middlewareMode: true, hmr: false, watch: null },
    });
    http = createHttpServer((request, response) => server.middlewares(request, response, () => {
      response.writeHead(404);
      response.end("Owned visual fixtures only.");
    }));
    const base = await bindOwned(http);
    // Route every non-fixture destination to an owned listener that drops
    // the connection without reading or forwarding it. The exact fixture
    // scheme/port is the only bypass, not all of localhost. This fence also
    // covers requests outside the page's CDP target. In contrast to a
    // Fetch.requestPaused interceptor, it cannot race navigation canceling
    // a request ID or park a legitimate font fetch awaiting an acknowledgment.
    let deniedConnections = 0, canaryRequests = 0;
    deny = createTcpServer((socket) => { deniedConnections++; socket.destroy(); });
    const denyUrl = await bindOwned(deny);
    canary = createHttpServer((_request, response) => {
      canaryRequests++;
      response.writeHead(204);
      response.end();
    });
    const canaryUrl = await bindOwned(canary);
    stage = "start owned Chromium via inherited CDP pipes";
    const chrome = spawn(chromePath, [
      "--headless=new", "--remote-debugging-pipe",
      "--user-data-dir=" + profile.path, "--no-first-run", "--no-default-browser-check",
      "--disable-background-networking", "--disable-sync", "--use-mock-keychain",
      ...(process.env.MP_F_LISTEN_ONLY==="1"?["--mute-audio","--autoplay-policy=no-user-gesture-required"]:[]),
      "--proxy-server=" + denyUrl, "--proxy-bypass-list=<-loopback>;" + base,
      "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1", "--disable-quic",
      "about:blank",
    ], { detached: true, stdio: ["ignore", "ignore", "pipe", "pipe", "pipe"] });
    watched = watchBrowser(chrome);
    chrome.stderr.setEncoding("utf8").on("data", (chunk) => {
      chromiumStderr = (chromiumStderr + chunk).slice(-8_000);
    });
    stage = "connect owned Chromium control and page targets";
    control = connectVisualPipe(chrome.stdio[3], chrome.stdio[4]);
    const { product } = await control.send("Browser.getVersion").catch((error) => {
      throw watched.launchError ?? error;
    });
    console.log("M31B isolated fixture browser: " + product);
    const { targetInfos } = await control.send("Target.getTargets");
    const page = targetInfos.find((target) => target.type === "page" && target.url === "about:blank");
    assert(page, "Chromium did not expose the owned blank fixture page.");
    const { sessionId } = await control.send("Target.attachToTarget", { targetId: page.targetId, flatten: true });
    const browser = control.session(sessionId);
    const { send } = browser;
    await send("Page.enable");
    await send("Runtime.enable");
    // This is a cold-resource visual matrix, not a warm-cache test. With
    // interception on Chrome 159.0.8154.58, repeat navigations can leave
    // local faces pending in the browser without issuing a font request.
    // Disable HTTP caching only for this disposable fixture page; keep
    // actual font requests, fonts.ready, and the same screenshots/checks.
    await send("Network.enable");
    await send("Network.setCacheDisabled", { cacheDisabled: true });
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    const js = async (expression) => {
      const answer = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (answer.exceptionDetails) throw new Error(answer.exceptionDetails.exception?.description ?? answer.exceptionDetails.text);
      return answer.result.value;
    };
    const navigate = async (name, route, selector, label = name) => {
      stage = "mount " + label;
      await send("Page.navigate", { url: base + "/src/test-ui/" + route });
      await wait(async () => {
        try {
          return await js("location.href === " + JSON.stringify(base + "/src/test-ui/" + route) +
            " && !!document.querySelector(" + JSON.stringify(selector) + ")");
        } catch (error) {
          if (/Execution context was destroyed|Cannot find context|Inspected target navigated/.test(error.message)) return false;
          throw error;
        }
      }, label + " fixture mount");
      stage = "wait for fonts " + label;
      await js("document.fonts.ready.then(() => true)");
      stage = "assert " + label;
    };
    const click = (selector) => js("document.querySelector(" + JSON.stringify(selector) + ").click()");
    const keyboard = async (key, code, virtual) => {
      await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key, code, windowsVirtualKeyCode: virtual });
      await send("Input.dispatchKeyEvent", { type: "keyUp", key, code, windowsVirtualKeyCode: virtual });
    };
    const focused = () => js("document.activeElement?.matches(':focus-visible') && getComputedStyle(document.activeElement).outlineStyle !== 'none'");

    await navigate("bootstrap", "home.html", "[data-testid=home-theme-toggle]");
    stage = "verify the fixture-only network fence";
    const deniedBefore = deniedConnections;
    const deniedCheck = async (url) => js(`(async () => {
      try {
        await fetch(${JSON.stringify(url)}, { mode: "no-cors", cache: "no-store" });
        return false;
      } catch {
        return true;
      }
    })()`);
    assert(await deniedCheck(canaryUrl + "/not-the-fixture"), "an unlisted loopback origin was accessible");
    assert.equal(canaryRequests, 0, "Chromium reached a non-fixture loopback listener");
    assert(deniedConnections > deniedBefore, "the unlisted destination did not reach the owned deny listener");
    const externalBefore = deniedConnections;
    assert(await deniedCheck("http://movie-party-visual.invalid/not-the-fixture"), "an external origin was accessible");
    assert(deniedConnections > externalBefore, "the external-shaped request did not reach the owned deny listener");
    console.log("M31B network fence: owned fixture rendered; non-fixture loopback and external-shaped requests refused");
    // M41E: real shipped direct link component and command wrapper. Synthetic
    // IPC deliberately replies to the old check after its exact cancellation.
    if(process.env.MP_F_MODE_ONLY==="1"){
      for(const role of ["host","guest"]){
        await navigate("privacy "+role,ownFixture("call-modes")+"&role="+role,"[data-testid=room-ghost-mode]");
        await click("[data-testid=room-fullscreen]");
        await wait(()=>js("document.querySelector('[data-testid=room-fixture-scene]').dataset.fullscreen==='true'"),"synthetic fullscreen route");
        await click("[data-testid=cinema-chat-btn]");
        await wait(()=>js("Boolean(document.querySelector('[data-testid=chat-input]'))"),"actual chat focus");
        await js("document.querySelector('[data-testid=chat-input]').focus();document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{key:'P',ctrlKey:true,shiftKey:true,isComposing:true,bubbles:true,cancelable:true}));true");
        assert.equal(await js("document.querySelector('[data-testid=room-privacy-mode]').getAttribute('aria-pressed')"),"false");
        for(let i=0;i<3;i++){
          if(i===1)await js("(()=>{const d=document.createElement('dialog');d.id='owned-modal';d.innerHTML='<button>Owned modal</button>';document.body.append(d);d.showModal();return true;})()");
          if(i===0||i===1){
            await send("Input.dispatchKeyEvent",{type:"rawKeyDown",key:"P",code:"KeyP",windowsVirtualKeyCode:80,modifiers:10});
            await send("Input.dispatchKeyEvent",{type:"keyUp",key:"P",code:"KeyP",windowsVirtualKeyCode:80,modifiers:10});
          }else await click("[data-testid=room-privacy-mode]");
          await wait(()=>js("document.querySelector('[data-testid=room-privacy-mode]').getAttribute('aria-pressed')==='true'"),"Privacy entry "+role+" "+i);
          assert(!await js("Boolean(document.querySelector('[data-testid=cinema-mic-btn]'))"),"Privacy exposed social/mic controls");
          if(i===1)await js("document.querySelector('#owned-modal').close();document.querySelector('#owned-modal').remove();true");
          await click("[data-testid=room-privacy-mode]");
          await wait(()=>js("document.querySelector('[data-testid=room-privacy-mode]').getAttribute('aria-pressed')==='false'&&document.body.textContent.includes('Privacy ended. Camera and microphone remain off.')"),"privacy exit and clear notice");
          await wait(()=>js("document.querySelector('[data-testid=cinema-mic-btn]')?.getAttribute('aria-label')==='Unmute microphone'"),"receive-only UI after exit");
        }
        await click("[data-testid=room-ghost-mode]");
        await wait(()=>js("document.querySelector('[data-testid=room-ghost-mode]').getAttribute('aria-pressed')==='true'&&document.activeElement===document.querySelector('[data-testid=room-ghost-mode]')"),"visible ghost recovery focused");
        await click("[data-testid=room-ghost-mode]");
      }
      console.log("M41F rendered synthetic host/guest Privacy 3 entries/exits each via chat focus/IME, modal, visible buttons, fullscreen and receive-only exit; no physical capture.");
      return;
    }
    if(process.env.MP_F_LISTEN_ONLY==="1"){
      await navigate("instrumented call audio and chat","m41f-listening.html","#f-listening-proof");
      await click("#start-synthetic-listening");
      try {await wait(()=>js("document.querySelectorAll('audio').length===2&&Array.from(document.querySelectorAll('audio')).every(a=>a.srcObject?.getAudioTracks().length===1&&!a.muted)"),"two actual receive audio elements");}
      catch(error){console.error("Synthetic local audio status",await js("JSON.stringify({audio:Array.from(document.querySelectorAll('audio')).map(a=>({muted:a.muted,paused:a.paused,tracks:a.srcObject?.getAudioTracks().length,error:a.error?.code})),note:document.querySelector('[role=status]')?.textContent,energy:window.fAudioEnergy?.()})"));throw error;}
      await wait(()=>js("window.fAudioEnergy?.().every(x=>x.energy>0)"),"independent generated audio energy");
      const source=await js("Array.from(document.querySelectorAll('audio')).map(a=>a.srcObject.getAudioTracks()[0].id)");
      assert.equal(new Set(source).size,2,"one distinct source per peer");
      await wait(()=>js("document.querySelectorAll('video.f-owned-preview').length===2&&Array.from(document.querySelectorAll('video.f-owned-preview')).every(v=>v.muted&&v.srcObject?.getVideoTracks().length===1&&v.currentTime>0)"),"actual muted generated preview frames");
      await send("Emulation.setDeviceMetricsOverride",{width:900,height:600,deviceScaleFactor:1.5,mobile:false});
      await wait(()=>js("Boolean(document.querySelector('.camera-card-resize'))"),"actual floating resize at 1.5 DPI");
      await js("document.querySelector('.camera-card-resize').focus()");
      const changesBefore=await js("window.fListening.tileChanges");
      await keyboard("ArrowRight","ArrowRight",39);
      await wait(()=>js("window.fListening.tileChanges>"+String(changesBefore)),"keyboard tile resize");
      const fits=await js("(()=>{const r=document.querySelector('.camera-card').getBoundingClientRect();return r.left>=0&&r.top>=0&&r.right<=innerWidth+1&&r.bottom<=innerHeight+1;})()");
      assert(fits,"call tile escapes CSS viewport at 1.5 DPI");
      await js(`(()=>{const grip=document.querySelector('.camera-card-resize');grip.dispatchEvent(new PointerEvent('pointerdown',{pointerId:41,clientX:100,clientY:100,bubbles:true}));window.dispatchEvent(new PointerEvent('pointermove',{pointerId:41,clientX:112,clientY:110}));window.dispatchEvent(new PointerEvent('pointercancel',{pointerId:41}));return true;})()`);
      const cancelledChanges=await js("window.fListening.tileChanges");
      await js("window.dispatchEvent(new PointerEvent('pointermove',{pointerId:41,clientX:140,clientY:140}));true");
      assert.equal(await js("window.fListening.tileChanges"),cancelledChanges,"cancelled resize still changes tile");
      await js("document.querySelector('.camera-card-resize').dispatchEvent(new PointerEvent('pointerdown',{pointerId:42,clientX:100,clientY:100,bubbles:true}));window.fPreviewRefs=Array.from(document.querySelectorAll('video.f-owned-preview'));true");

      await click("#hide-synthetic-previews");
      await wait(()=>js("!document.querySelector('video.f-owned-preview')&&window.fPreviewRefs.every(v=>v.srcObject===null)&&document.querySelectorAll('audio').length===2"),"preview-only hide releases video element, not call audio");
      const hiddenChanges=await js("window.fListening.tileChanges");
      await js("window.dispatchEvent(new PointerEvent('pointermove',{pointerId:42,clientX:140,clientY:140}));true");
      assert.equal(await js("window.fListening.tileChanges"),hiddenChanges,"unmounted tile retained resize callback");


      await click("details summary");
      await wait(()=>js("document.querySelector('[aria-label=\"Call output device\"] option[value=fixture-a]')!==null"),"fixture output inventory");
      await js("document.querySelector('input[type=range]').focus()");
      await keyboard("Home","Home",36);
      await wait(()=>js("document.querySelectorAll('audio')[0].volume===0&&document.querySelectorAll('audio')[1].volume===1"),"one local peer muted by own volume");
      const actualOutputSupported=await js("window.fListening.supported");
      assert.equal(actualOutputSupported,true,"Managed Chromium must expose a real sink-selection API");
      const setOutput=(id)=>js(`(()=>{const x=document.querySelector('[aria-label="Call output device"]');x.value=${JSON.stringify(id)};x.dispatchEvent(new Event('change',{bubbles:true}));return true;})()`);
      await js("window.fListening.hold=true");
      await setOutput("fixture-a");
      await wait(()=>js("window.fListening.release.length===2&&Array.from(document.querySelectorAll('audio')).every(a=>a.muted)"),"two owned output changes pending, no unintended playback");
      await setOutput("fixture-b");
      await js("window.fListening.release.splice(0).forEach(r=>r())");
      await wait(()=>js("document.body.textContent.includes('Call output unavailable')&&Array.from(document.querySelectorAll('audio')).every(a=>a.muted)"),"newer refused sink fail closed");
      await setOutput("");
      await wait(()=>js("Array.from(document.querySelectorAll('audio')).every(a=>!a.muted&&a.sinkId==='')"),"explicit default restored through actual sink API");
      assert.equal(await js("document.querySelectorAll('audio')[0].volume"),0);
      assert.deepEqual(await js("Array.from(document.querySelectorAll('audio')).map(a=>a.srcObject.getAudioTracks()[0].id)"),source);
      console.log("M41F actual local instrumented two-source energy, one sink per peer, independent volume, stale output/refusal and explicit default; actual output API present, synthetic nondefault devices only, browser-muted.");
      const draft=body=>js(`(()=>{const el=document.querySelector('[data-testid=chat-input]');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,${JSON.stringify(body)});el.dispatchEvent(new Event('input',{bubbles:true}));return true;})()`);
      await js("window.fListening.chatMode='lose'");
      await draft("same test words");await click("[data-testid=chat-send-btn]");
      await wait(()=>js("document.querySelector('#f-listening-proof').dataset.delivery==='failed'"),"uncertain lost receipt");
      assert.equal(await js("document.querySelector('#f-listening-proof').dataset.history"),"0");
      await js("window.fListening.chatMode='refuse'");
      await js("Array.from(document.querySelectorAll('button')).find(b=>b.textContent==='Retry').click()");
      await wait(()=>js("document.querySelector('#f-listening-proof').dataset.delivery==='failed'&&window.fListening.chatIds.length===2"),"refused retry cannot settle older unknown delivery");
      await js("window.fListening.chatMode='accept'");
      await js("Array.from(document.querySelectorAll('button')).find(b=>b.textContent==='Retry').click()");
      await wait(()=>js("document.querySelector('#f-listening-proof').dataset.delivery==='sent'&&document.querySelector('#f-listening-proof').dataset.history==='1'"),"exact retry accepted");
      assert.equal(await js("window.fListening.chatIds[0]===window.fListening.chatIds[1]&&window.fListening.chatIds[1]===window.fListening.chatIds[2]"),true);
      assert(await js("document.body.textContent.includes('Room accepted')"));
      await draft("same test words");await click("[data-testid=chat-send-btn]");
      await wait(()=>js("document.querySelector('#f-listening-proof').dataset.history==='2'"),"same-text independent message");
      assert.equal(await js("window.fListening.chatIds[2]!==window.fListening.chatIds[3]"),true);
      await js("window.fListening.chatMode='refuse'");
      await draft("fixture refused");await click("[data-testid=chat-send-btn]");
      await wait(()=>js("document.querySelector('#f-listening-proof').dataset.delivery==='refused'"),"explicit refusal");
      assert(await js("document.body.textContent.includes('Room refused this message.')"));
      assert.equal(await js("Array.from(document.querySelectorAll('button')).some(b=>b.textContent==='Retry')"),false);
      await js("window.fListening.chatMode='late'");
      await draft("retired message");await click("[data-testid=chat-send-btn]");
      await wait(()=>js("typeof window.fListening.chatRelease==='function'"),"held old receipt");
      await draft("keep newer draft");await click("#new-listening-room");
      await js("window.fListening.chatRelease()");
      await wait(()=>js("document.querySelector('#f-listening-proof').dataset.history==='0'&&document.querySelector('#f-listening-proof').dataset.delivery===''"),"successor excludes retired receipt");
      assert.equal(await js("document.querySelector('[data-testid=chat-input]').value"),"keep newer draft");
      await wait(()=>js("document.querySelectorAll('audio')[0].volume===1&&document.querySelectorAll('audio')[1].volume===1"),"peer volume resets under new room ownership");
      console.log("M41F actual rendered chat: unknown/refused/room-accepted, lost ACK exact-ID retry, same text distinct, newer draft and successor preserved.");
      const {data}=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41f-local-listening.png"),Buffer.from(data,"base64"));
      return;
    }
    if(process.env.MP_F_DIAG_ONLY==="1"){
      await navigate("diagnostic privacy","m31b.html?view=settings&fdiag=1","[data-testid=settings-general]");
      await js(`(() => {
        window.showSaveFilePicker=async()=>({createWritable:async()=>({
          write:async(blob)=>{window.fixtureDiagnostic=await blob.text()},
          close:async()=>undefined,
        })});
        Array.from(document.querySelectorAll('[aria-label="Settings sections"] button')).find(b=>b.textContent.trim()==="Diagnostics").click();
        return true;
      })()`);
      await wait(()=>js("Boolean(document.querySelector('[data-testid=settings-diagnostics]'))"),"diagnostic settings mounted");
      await js("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='Export').click()");
      const payload=await wait(()=>js("window.fixtureDiagnostic"),"actual exported local JSON");
      const data=JSON.parse(payload);
      const privateMatches=["DIAGNOSTIC_PRIVATE_","192.0.2.42","fixture.invalid","31337"].filter(x=>payload.includes(x));
      console.log("M41F actual diagnostic export summary: private markers="+privateMatches.join(",")+"; keys="+Object.keys(data).join(","));
      assert.equal(privateMatches.length,0,"Diagnostic export must not include raw private URLs, names, IDs, SDP or IP:port");
      assert.ok(data.app && data.network && data.room && data.call,"Technical status should remain exported");
      return;
    }
    if(process.env.MP_G_READY_CLOCK_CAPTURE){
      const evidence=JSON.parse(await readFile(process.env.MP_G_READY_CLOCK_CAPTURE,"utf8"));
      const selector="[data-testid=enter-cinema-btn]";
      await navigate("actual Rust recovery-ready projection",ownFixture("ready-clock"),selector);
      const update=async(projection)=>{
        await js("window.dispatchEvent(new CustomEvent('m41g-clock-ready-evidence',{detail:"+JSON.stringify(projection)+"}));true");
        const expected=projection.participants.map(p=>[p.displayName,p.connected,p.mediaReady].join(":")).join("|");
        await wait(()=>js("document.querySelector('[data-testid=m41g-clock-projected]').textContent==="+JSON.stringify(expected)),"exact rendered Rust participant projection");
      };
      await update(evidence.blocked);
      assert(await js("document.querySelector("+JSON.stringify(selector)+").disabled"),"actual missing-clock roster must disable Start");
      await click(selector);
      assert.equal(await js("document.querySelector('[data-testid=m31b-fixture-note]').textContent"),"","disabled Start cannot submit");
      const blocked=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41g-clock-blocked.png"),Buffer.from(blocked.data,"base64"));
      await update(evidence.current);
      const current=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41g-clock-current.png"),Buffer.from(current.data,"base64"));
      assert.equal(await js("document.querySelector("+JSON.stringify(selector)+").disabled"),false,"the authentic current two-person roster must enable Start without an invented local presence");
      assert.equal(await js("document.querySelector('[data-testid=m31b-fixture-note]').textContent"),"","clock receipt does not auto-submit Play");
      await click(selector);
      await wait(()=>js("document.querySelector('[data-testid=m31b-fixture-note]').textContent==='accepted'"),"explicit enabled Start");
      console.log("M41G exact Rust blocked/current clock projection rendered by production ReadyCheck: disabled→enabled; no auto-play, explicit click only.");
      return;
    }
    if(process.env.MP_G_VISUAL_ONLY==="1"){
      await navigate("owned delayed watchlist","watchlist.html?m41g=1","[data-testid=watchlist-title-input]");
      await wait(()=>js("Boolean(document.querySelector('.wl-actions .qi-icon-btn'))"),"actual row controls loaded");
      assert(await js(`Array.from(document.querySelectorAll('.wl-actions .qi-icon-btn')).every(b=>Boolean(b.getAttribute('aria-label')))`),"all actual Watchlist icon actions retain accessible names");
      assert(await js(`Array.from(document.querySelectorAll('button[data-testid^=watchlist-watched-]')).every(b=>['true','false'].includes(b.getAttribute('aria-pressed')))`),"actual watched controls retain pressed state");
      const title=value=>js(`(()=>{const e=document.querySelector('[data-testid=watchlist-title-input]');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(e,${JSON.stringify(value)});e.dispatchEvent(new Event('input',{bubbles:true}));return true})()`);
      const complete=(q,t,ok=true)=>js(`window.gWatchlist.complete(${JSON.stringify(q)},${JSON.stringify(t)},${JSON.stringify(ok)})`);
      await title("older query");await wait(()=>js("window.gWatchlist.requested('older query')"),"older request pending");
      await title("newer query");await wait(()=>js("window.gWatchlist.requested('newer query')"),"newer request pending");
      await complete("newer query","Newer fixture result");
      await wait(()=>js("document.body.textContent.includes('Newer fixture result')"),"new result visible");
      await complete("older query","Retired fixture result");
      await new Promise(resolve=>setTimeout(resolve,180));
      const observed=await js("({old:document.body.textContent.includes('Retired fixture result'),latest:document.body.textContent.includes('Newer fixture result')})");
      const shot=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41g-deferred-search.png"),Buffer.from(shot.data,"base64"));
      console.log("M41G actual delayed results "+JSON.stringify(observed));
      assert(!observed.old&&observed.latest,"an older success must never overwrite the current query");
      const request=async q=>{await title(q);await wait(()=>js(`window.gWatchlist.requested(${JSON.stringify(q)})`),"owned deferred "+q)};
      const textClick=label=>js(`(()=>{const b=Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()===${JSON.stringify(label)});if(!b||b.disabled)return false;b.click();return true})()`);
      const visible=value=>js(`document.body.textContent.includes(${JSON.stringify(value)})`);
      const paused=()=>new Promise(resolve=>setTimeout(resolve,130));
      await request("old failure");await request("new success");await complete("new success","Fresh fixture");
      await wait(()=>visible("Fresh fixture"),"fresh success");
      await complete("old failure","Unused",false);await paused();
      assert(await visible("Fresh fixture"));assert(!(await visible("Movie search is unavailable right now")));
      await request("old cleared");await title("");await complete("old cleared","Never after clear");await paused();
      assert(!(await visible("Never after clear")));
      await request("choose title");await complete("choose title","Chosen fixture");await wait(()=>visible("Chosen fixture"),"select metadata");
      assert(await js("(()=>{document.querySelector('.wl-suggestion').click();return true;})()"));
      await request("manual edited");assert(await textClick("I have the file"));await wait(()=>visible("dune-part-two.mkv"),"basename only");
      await complete("manual edited","Never after attach");await paused();assert(!(await visible("Never after attach")));
      await title("Different movie");await wait(()=>visible("Title changed. Keep this file?"),"unrelated attachment confirmation");
      assert(await js("document.querySelector('[data-testid=watchlist-add-btn]').disabled"));
      assert(await textClick("Keep file"));await wait(()=>js("!document.querySelector('[data-testid=watchlist-add-btn]').disabled"),"explicitly retained attachment");
      await request("Final manual movie");await wait(()=>visible("Title changed. Keep this file?"),"second edit confirmation");
      assert(await textClick("Keep file"));await click("[data-testid=watchlist-add-btn]");
      await wait(()=>js("window.gWatchlist.last()?.title==='Final manual movie'"),"actual proposal payload");
      const payload=await js("window.gWatchlist.last()");assert.equal(payload.year,null);assert.equal(payload.tmdbId,null);assert.equal(payload.mediaId,"dune-part-two.mkv");
      await complete("Final manual movie","Never after proposal");await paused();
      assert(!(await visible("Never after proposal")));
      await title("Edit not submitted");await js("window.gWatchlist.delayRead()");
      await wait(()=>js("window.gWatchlist.readHeld()"),"prior list refresh held");
      await js("window.gWatchlist.remote('Peer visible now')");
      await wait(()=>visible("Peer visible now"),"live snapshot subscription");
      await js("window.gWatchlist.releaseRead()");await paused();
      assert(await visible("Peer visible now"));assert(await js("document.querySelector('[data-testid=watchlist-title-input]').value==='Edit not submitted'"));
      await js("window.gWatchlist.failMutation()");
      assert(await js("(()=>{document.querySelector('[data-testid=watchlist-add-btn]').click();return true})()"));
      await wait(()=>visible("could not be saved"),"failed save not successful");
      assert(await js("document.querySelector('[data-testid=watchlist-title-input]').value==='Edit not submitted'"));
      await js("window.gWatchlist.failRead()");await wait(()=>visible("could not be loaded"),"failed read distinct from empty");
      await js("window.gWatchlist.refresh()");await wait(()=>visible("Peer visible now"),"recover read");
      await js("window.gWatchlist.overflow()");await wait(()=>visible("Saved beyond the active 200"),"overflow retained accessible");
      const beforeOverflowShot=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41g-overflow.png"),Buffer.from(beforeOverflowShot.data,"base64"));
      await request("leave pending");await click("[data-testid=watchlist-back-btn]");await wait(()=>js("!document.querySelector('[data-testid=watchlist-title-input]')"),"view retired");
      await complete("leave pending","Never after Back");await js("window.gWatchlist.remount()");await wait(()=>js("Boolean(document.querySelector('[data-testid=watchlist-title-input]'))"),"view remounted");assert(!(await visible("Never after Back")));
      console.log("M41G actual stale success/failure/clear/attachment/submit/Back, year reset, explicit retention, durable list live revision + late fetch, refusal vs empty, overflow UI: synthetic headless PASS.");
      return;
    }
    if(process.env.MP_E_VISUAL_ONLY==="1"){
      await navigate("direct verification","direct-verification.html","#proof");
      await js(`(() => {
        const input=document.querySelector('input[type=url]');
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'https://movie-party-visual.invalid/owned.mp4#sha256='+'a'.repeat(64));
        input.dispatchEvent(new Event('input',{bubbles:true}));return true;
      })()`);
      await wait(()=>js("Array.from(document.querySelectorAll('button')).some(b=>b.textContent.includes('Check link')&&!b.disabled)"),"enabled direct check");
      assert(await js("(()=>{const b=Array.from(document.querySelectorAll('button')).find(b=>b.textContent.includes('Check link'));if(!b)return false;b.click();return true;})()"));
      await wait(()=>js("document.querySelector('#proof').dataset.started==='1' && document.body.textContent.includes('2.0') && document.body.textContent.includes('10.0') && document.body.textContent.includes('Cancel check')"),"actual scoped progress and cancellation");
      const shot=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41e-exact-progress.png"),Buffer.from(shot.data,"base64"));
      assert(await js("(()=>{const b=Array.from(document.querySelectorAll('button')).find(b=>b.textContent.includes('Cancel check'));if(!b)return false;b.click();return true;})()"));
      await wait(()=>js("document.querySelector('#proof').dataset.cancelled==='1' && document.querySelector('#proof').dataset.revision==='102' && !document.body.textContent.includes('Cancel check')"),"exact cancellation succeeded");
      await new Promise(resolve=>setTimeout(resolve,150));
      assert(await js("document.querySelector('#proof').dataset.revision==='102' && !document.body.textContent.includes('Cancel check')"),"late result cannot reintroduce retired check");
      console.log("M41E actual shipped direct link click/progress/current check cancellation/stale response revision passed; synthetic IPC only");
      return;
    }
    // M41D: the actual shipped controls, isolated synthetic IPC only.
    stage="M41D scoped playback settings";
    await navigate("playback-settings","playback-personalization.html","[data-testid=settings-playback-advanced]");
    await wait(()=>js("Boolean(document.querySelector('[data-testid=quality-tier]'))"),"quality projection");
    assert(await js("document.querySelector('[data-testid=quality-tier] option[value=\"480p\"]').disabled"),"no grant means no lower tier");
    await click("[data-testid=sharing-start]");
    await wait(()=>js("!document.querySelector('[data-testid=quality-tier] option[value=\"480p\"]').disabled"),"current source grant");
    await js("(() => {const s=document.querySelector('[data-testid=quality-tier]'); s.value='480p';s.dispatchEvent(new Event('change',{bubbles:true}));return true;})()");
    await wait(()=>js("Boolean(document.querySelector('[data-testid=transcode-progress]'))"),"live encoding progress while command pending");
    assert.equal(await js("document.querySelector('[data-testid=quality-tier]').value"),"original","preference never claims an undelivered picture");
    await js("Array.from(document.querySelectorAll('button')).find(b=>b.textContent==='Original file').click()");
    await wait(()=>js("!document.querySelector('[data-testid=transcode-progress]')"),"newer Original wins");
    await sleep(3700);
    assert(await js("!document.querySelector('[data-testid=rendition-active]') && document.querySelector('[data-testid=quality-tier]').value==='original'"),"late cancelled completion cannot replace the picture");
    await js("(() => {const s=document.querySelector('[aria-labelledby=local-options] select');s.value='wide';s.dispatchEvent(new Event('change',{bubbles:true}));return true;})()");
    await wait(()=>js("document.querySelector('[aria-labelledby=local-options]').innerText.includes('video-aspect-override=wide')"),"device aspect readback");
    await click("[aria-labelledby=local-options] input[type=checkbox]");
    await wait(()=>js("document.querySelector('[aria-labelledby=local-options]').innerText.includes('mute=yes')"),"device mute readback");
    await js("document.querySelector('[aria-labelledby=local-options] input[type=range]').focus()");
    await keyboard("Home","Home",36);
    await wait(()=>js("document.querySelector('[aria-labelledby=local-options]').innerText.includes('volume=0')"),"accessible device volume readback");
    await click("[data-testid=sharing-stop]");
    await wait(()=>js("Boolean(document.querySelector('[data-testid=sharing-start]')) && document.querySelector('[data-testid=quality-tier] option[value=\"480p\"]').disabled"),"revoked grant readback");
    await navigate("guest-playback","playback-personalization.html?guest=1","[data-testid=settings-playback-advanced]");
    await wait(()=>js("Boolean(document.querySelector('[data-testid=sharing-start]'))"),"guest settings");
    assert(await js("!document.querySelector('[data-testid=quality-tier]') && document.querySelector('[data-testid=sharing-start]').disabled"),"guest cannot mutate host quality");
    await navigate("no-encoder","playback-personalization.html?noencoder=1","[data-testid=settings-playback-advanced]");
    await wait(()=>js("document.querySelector('[data-testid=settings-playback-advanced]').innerText.includes('No encoder for this file/platform')"),"visible encoder limitation");
    assert(await js("!document.querySelector('[data-testid=quality-tier]')"),"no fictitious encoder ladder");
    console.log("M41D playback visual: scoped grant, pending Original cancellation, stale completion, local device controls, guest refusal, missing encoder passed (synthetic IPC).");
    if(process.env.MP_D_VISUAL_ONLY==="1"){
      const {data}=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41d-no-encoder.png"),Buffer.from(data,"base64"));
      await navigate("playback-settings","playback-personalization.html","[data-testid=settings-playback-advanced]");
      await wait(()=>js("Boolean(document.querySelector('[data-testid=quality-tier]'))"),"host settings capture");
      const host=await send("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
      await writeFile(path.join(destination,"m41d-host-settings.png"),Buffer.from(host.data,"base64"));
      await writeFile(path.join(destination,"m41d-targeted.json"),JSON.stringify({fixtureOnly:true,networkFence:true,scopedGrant:true,staleCompletion:true,deviceControls:true,guestRefusal:true,missingEncoder:true})+"\n");
      return;
    }

    await js("localStorage.removeItem('movie-party.theme')");
    await navigate("default", "m31b.html", "[aria-labelledby=loading-title]");
    assert.equal(await js("document.documentElement.dataset.theme"), "dark");
    await navigate("theme toggle", "home.html", "[data-testid=home-theme-toggle]");
    // Retain DOM identity in-page; returning the assigned element would
    // make CDP try to serialize a mounted React DOM object by value.
    await js("(() => { window.__homeBefore = document.querySelector('[data-testid=home-screen]'); return true; })()");
    await click("[data-testid=home-theme-toggle]");
    assert.equal(await js("document.documentElement.dataset.theme"), "light");
    assert(await js("window.__homeBefore === document.querySelector('[data-testid=home-screen]')"), "home element remounted");
    await navigate("theme restored", ownFixture("settings"), "[data-testid=settings-general]");
    stage = "M41C local profile photo selection and keyboard focus";
    const photoInput = "[data-testid=local-profile-photo-input]";
    const photoPreview = "[data-testid=local-profile-photo-preview]";
    const photoKey = "movie-party.local-profile-photo";
    assert(await js(`(() => {
      const input = document.querySelector(${JSON.stringify(photoInput)});
      input.focus();
      return getComputedStyle(input.parentElement).outlineStyle !== "none";
    })()`), "the local photo chooser must have visible keyboard focus");
    await js(`(async () => {
      const canvas = document.createElement("canvas");
      canvas.width = 160; canvas.height = 96;
      const context = canvas.getContext("2d");
      context.fillStyle = "#6658ad"; context.fillRect(0,0,160,96);
      context.fillStyle = "#e9c677"; context.fillRect(30,12,60,60);
      const blob = await new Promise(resolve => canvas.toBlob(resolve,"image/png"));
      const input = document.querySelector(${JSON.stringify(photoInput)});
      const files = new DataTransfer();
      files.items.add(new File([blob],"owned-local-fixture.png",{type:"image/png"}));
      input.files = files.files; input.dispatchEvent(new Event("change",{bubbles:true}));
      return true;
    })()`);
    await wait(() => js(`(() => {
      const img = document.querySelector(${JSON.stringify(photoPreview)});
      return !!img && img.naturalWidth === 128 && img.naturalHeight === 128;
    })()`), "local photo safely cropped and re-encoded");
    const localPhoto = await js("localStorage.getItem(" + JSON.stringify(photoKey) + ")");
    assert(localPhoto.startsWith("data:image/jpeg;base64,") && localPhoto.length <= 32000);
    assert.equal(await js("document.querySelector(" + JSON.stringify(photoPreview) + ").getAttribute('src')"), localPhoto);
    stage = "M41C invalid compressed dimensions preserve prior local photo";
    await js(`(() => {
      const data = new DataView(new ArrayBuffer(24));
      [[0,0x89504e47],[4,0x0d0a1a0a],[8,13],[12,0x49484452],[16,30000],[20,64]].forEach(([i,v])=>data.setUint32(i,v));
      const input = document.querySelector(${JSON.stringify(photoInput)});
      const files = new DataTransfer(); files.items.add(new File([data.buffer],"huge-claim.png",{type:"image/png"}));
      input.files = files.files; input.dispatchEvent(new Event("change",{bubbles:true}));
      return true;
    })()`);
    await wait(() => js("document.body.innerText.includes('at most 2048')"), "oversize header rejected");
    assert.equal(await js("localStorage.getItem(" + JSON.stringify(photoKey) + ")"), localPhoto);
    await navigate("M41C local photo reload", ownFixture("settings"), photoPreview);
    assert.equal(await js("document.querySelector(" + JSON.stringify(photoPreview) + ").getAttribute('src')"), localPhoto);
    await navigate("M41C local photo in own lobby", ownFixture("lobby"), "[data-testid=local-profile-photo-roster]");
    assert.equal(await js("document.querySelectorAll('[data-testid=local-profile-photo-roster]').length"), 1);
    assert.equal(await js("document.querySelector('[data-testid=local-profile-photo-roster]').closest('[data-device-id]').getAttribute('data-device-id')"), "host");
    assert(await js("!!document.querySelector('[data-device-id=guest]') && !document.querySelector('[data-device-id=guest] [data-testid=local-profile-photo-roster]')"));
    await navigate("M41C local photo in own Ready Check", ownFixture("ready"), "[data-testid=local-profile-photo-roster]");
    assert.equal(await js("document.querySelectorAll('[data-testid=local-profile-photo-roster]').length"), 1);
    assert.equal(await js("document.querySelector('[data-testid=local-profile-photo-roster]').closest('[data-device-id]').getAttribute('data-device-id')"), "host");
    assert(await js("!!document.querySelector('[data-device-id=guest]') && !document.querySelector('[data-device-id=guest] [data-testid=local-profile-photo-roster]')"));
    await navigate("M41C local photo remove", ownFixture("settings"), photoPreview);
    await click("[data-testid=local-profile-photo-remove]");
    await wait(() => js("!document.querySelector(" + JSON.stringify(photoPreview) + ")"), "initials fallback after local photo removal");
    assert.equal(await js("localStorage.getItem(" + JSON.stringify(photoKey) + ")"), null);
    console.log("M41C profile photo: keyboard focus, actual choose/import/crop/re-encode, bounded invalid input, reload, own roster only (Lobby/Ready Check), remove, initials fallback passed (local synthetic rendering only)");
    assert.equal(await js("document.documentElement.dataset.theme"), "light", "bootstrap did not restore the saved appearance");
    await js("document.querySelector('[aria-label=Appearance] button').click()");
    assert.equal(await js("document.documentElement.dataset.theme"), "dark", "Appearance row did not switch the same preference");

    // M32B: the real Streaming view with scoped metadata and IPC fixtures.
    // Its runtime handoff and exact-room identity are exercised by Rust.
    await navigate("M32B discovery", "provider-content.html?discovery=1", "#stream-search");
    const clickText = (word) => js("Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === " + JSON.stringify(word) + ").click()");
    const textIn = (selector, word) => js("Boolean(document.querySelector(" + JSON.stringify(selector) + ")?.textContent.includes(" + JSON.stringify(word) + "))");
    const search = (word) => js(`(() => {
      const input = document.querySelector('#stream-search');
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, ${JSON.stringify(word)});
      input.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    await search("Fixture outage");
    await wait(() => textIn(".streaming-setup", "TMDB is busy"), "rate-limited search");
    await search("Fixture Cinema");
    await wait(() => textIn("[aria-label='Matching titles']", "TV show · 2024"), "ambiguous titles kept distinct");
    assert(await textIn("[aria-label='Matching titles']", "Movie · 2018"));
    await js(`Array.from(document.querySelectorAll("[aria-label='Matching titles'] button")).find(b => b.textContent.includes('TV show')).click()`);
    const chooseRegion = (code) => js(`(() => {
      const select = document.querySelector('#stream-region');
      select.value = ${JSON.stringify(code)};
      select.dispatchEvent(new Event('change', { bubbles: true }));
    })()`);
    await chooseRegion("GB");
    await wait(() => textIn("[aria-label='Where to watch']", "Amazon Video UK"), "selected regional offers");
    assert.equal(await textIn("[aria-label='Where to watch']", "YouTube"), false);
    await chooseRegion("IN");
    await wait(() => textIn("[aria-label='Where to watch']", "Ad-supported"), "distinct offer kinds");
    for (const kind of ["Subscription", "Free", "Rental", "Purchase"]) {
      assert(await textIn("[aria-label='Where to watch']", kind), kind);
    }
    const pickOffer = (name) => js(`Array.from(document.querySelectorAll("[aria-label='Where to watch'] button")).find(b => b.textContent.includes(${JSON.stringify(name)})).click()`);
    await pickOffer("Amazon Prime Video");
    assert(await textIn("[aria-label='External streaming']", "watch in your browser, not in Cinema"));
    assert.equal(await js("document.body.dataset.explicitProvider ?? null"), null, "selection must not open a browser");
    await clickText("Open service home page");
    await wait(() => js("document.body.dataset.explicitProvider === 'prime'"), "provider handoff needs a distinct click");
    await clickText("Start manual website room");
    await wait(() => textIn("aside", "Creating manualWebsite"), "external provider uses a social-only manual room");
    await clickText("Finish creation");
    await wait(() => textIn("aside", "Created manualWebsite"), "manual room completed");
    await pickOffer("YouTube");
    assert(await textIn("[aria-label='Public YouTube video']", "Only eligible public embeds play"));
    assert.equal(await js("document.querySelector('[aria-label=\"Public YouTube video\"] input')===null"), true);
    await clickText("Paste a YouTube link");
    await wait(()=>js("Boolean(document.querySelector('[data-testid=link-url-input]'))"),"single Paste Link screen");
    assert.equal(await js("document.activeElement===document.querySelector('[data-testid=link-url-input]')"),true);
    assert.equal(await js("document.querySelector('[data-testid=prepare-cinema-btn]').disabled"),true);
    await js(`(() => {
      const input = document.querySelector('[data-testid="link-url-input"]');
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, 'https://www.youtube.com/watch?v=abcdefghijk');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    await wait(()=>js("document.querySelector('[data-testid=prepare-cinema-btn]')?.disabled === false"), "native-generated public link decision");
    await click("[data-testid=prepare-cinema-btn]");
    await wait(() => textIn("aside", "Creating youtube"), "exact user-selected public link reaches native creation without browser");
    await clickText("Finish creation");
    await wait(() => textIn("aside", "Created youtube"), "YouTube linked room completed");
    assert(!await js("Boolean(document.body.dataset.legacyProviderCalled)"));
    await js("localStorage.removeItem('mp_tmdb_token')");
    console.log("P3 isolated discovery fixture: ambiguity, region, offers, explicit browser/manual room and public YouTube handoff passed");

    // M33B: shipped remote assets + synthetic API, and the actual Cinema view
    // with synthetic mode acknowledgements. No person, account or device IO.
    await send("Emulation.setDeviceMetricsOverride", {
      width: 390, height: 844, deviceScaleFactor: 1, mobile: true,
    });
    await navigate("M33B phone", "mobile-remote.html", "#toggle");
    await wait(() => js("document.getElementById('connection').textContent === 'Live'"), "phone poll");
    assert.equal(await js("document.documentElement.dataset.theme"), "dark");
    await click("#theme-toggle");
    assert.equal(await js("document.documentElement.dataset.theme"), "light");
    assert(await js("document.documentElement.scrollWidth <= innerWidth + 1"), "phone overflows at 390px");
    assert(await js("document.getElementById('toggle').getBoundingClientRect().height >= 44"), "phone play target too small");
    await click("#toggle");
    await wait(() => js("document.getElementById('toggle').getAttribute('data-action') === 'play'"), "phone pause acknowledgement");
    assert.equal(await js("document.getElementById('command-notice').textContent"), "Pause request accepted.");
    await send("Page.reload");
    await wait(() => js("document.documentElement?.dataset.theme === 'light' && !!document.getElementById('toggle')"),
      "phone theme restored after its replacement document mounts");

    await send("Emulation.setDeviceMetricsOverride", {
      width: 1280, height: 800, deviceScaleFactor: 1, mobile: false,
    });
    await navigate("M33B modes", ownFixture("call-modes"), "[data-testid=room-ghost-mode]");
    await click("[data-testid=room-fullscreen]");
    await wait(() => js("document.querySelector('[data-testid=room-fixture-scene]')?.dataset.fullscreen === 'true'"), "app fullscreen request");
    await click("[data-testid=room-ghost-mode]");
    await wait(() => js("document.querySelector('[data-testid=room-ghost-mode]')?.getAttribute('aria-label') === 'Exit Ghost Mode'"), "Ghost from visible control");
    assert(await js("document.activeElement === document.querySelector('[data-testid=room-ghost-mode]')"), "mode exit is not focused");
    assert.equal(await js("Boolean(document.querySelector('[data-testid=cinema-chat-btn]'))"), false);
    assert(await js("Boolean(document.querySelector('[data-testid=cinema-play-btn]'))"), "Ghost removed playback controls");
    await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "P", code: "KeyP", windowsVirtualKeyCode: 80, modifiers: 10 });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: "P", code: "KeyP", windowsVirtualKeyCode: 80, modifiers: 10 });
    await wait(() => js("document.querySelector('[data-testid=room-privacy-mode]')?.getAttribute('aria-pressed') === 'true'"), "Privacy by keyboard");
    assert.equal(await js("document.querySelector('[data-testid=m31b-fixture-note]').textContent"), "capture-stopped");
    await click("[data-testid=room-privacy-mode]");
    await wait(() => js("document.querySelector('[data-testid=room-ghost-mode]')?.getAttribute('aria-pressed') === 'true'"), "prior Ghost restored");
    await click("[data-testid=room-ghost-mode]");
    await wait(() => js("document.querySelector('[data-testid=cinema-mic-btn]')?.getAttribute('aria-label') === 'Unmute microphone'"), "Privacy did not restore the microphone");
    console.log("M33B browser fixture: phone authority/theme and cinema mode controls verified");

    for (const [width, height, ratio] of windows) {
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: ratio, mobile: false });
      for (const theme of ["dark", "light"]) {
        await js("localStorage.setItem('movie-party.theme'," + JSON.stringify(theme) + ")");
        for (const [name, route, selector] of scenes) {
          const label = [name, theme, width + "x" + height, ratio].join("-");
          await navigate(name, route, selector, label);
          // Older preexisting fixture documents don't have the desktop bootstrap.
          // Drive exactly the same root attribute that the settings controls change.
          await js("document.documentElement.dataset.theme = " + JSON.stringify(theme));
          const result = await js(`(() => {
            const root = document.querySelector('#root');
            const panel = document.querySelector(${JSON.stringify(selector)});
            const background = getComputedStyle(root).backgroundColor;
            const rect = panel.getBoundingClientRect();
            return {background, x:rect.x, width:rect.width, rootBox:root.clientWidth, rootScroll:root.scrollWidth,
              motion:matchMedia('(prefers-reduced-motion: reduce)').matches};
          })()`);
          assert.equal(result.background, theme === "dark" ? "rgb(5, 5, 11)" : "rgb(250, 248, 244)", label);
          assert(result.width > 0 && result.x >= -2 && result.x + result.width <= width + 2, "fixture width: " + label);
          assert(result.rootScroll <= result.rootBox + 2, "horizontal overflow: " + label);
          assert(result.motion, "reduced motion did not apply");
          if (name === "cinema") assert.equal(await js("getComputedStyle(document.querySelector('.movie-frame')).backgroundColor"), "rgb(0, 0, 0)", label);
          if (name === "tailscale") {
            for (const text of ["Open Tailscale", "Check again"]) {
              const box = await js("Array.from(document.querySelectorAll('button')).find(b => b.textContent.includes(" +
                JSON.stringify(text) + ")).getBoundingClientRect().toJSON()");
              assert(box.height >= 44 && box.y >= 0 && box.bottom <= height, "inaccessible Tailscale action: " + label);
            }
          }
          if (name === "lobby" && ratio === 1 && width === 900) {
            await click("[data-testid=lobby-chat-btn]");
            await click("[data-testid=lobby-call-btn]");
            await wait(() => js("Boolean(document.querySelector('.camera-card--inline') && document.querySelector('.chat-compose-bar'))"), "inline lobby chat/call");
            assert(await js("document.querySelector('.lobby-ready-actions').getBoundingClientRect().bottom <= document.querySelector('.chat-compose-bar').getBoundingClientRect().top"), "chat overlaps readiness");
          }
          if (name === "create" && ratio === 1 && width === 900) {
            assert(await js("document.querySelector('[data-testid=prepare-cinema-btn]').disabled"), "empty file must not be accepted");
            await click("[data-testid=upload-pick-btn]");
            await wait(() => js("Boolean(document.querySelector('.create-file-name')?.title.endsWith('final.mkv'))"), "full accessible filename");
            await click("[data-testid=prepare-cinema-btn]");
            await wait(() => js("Boolean(document.querySelector('[data-testid=create-room-btn]'))"), "create confirmation");
            assert.equal(await js("Array.from(document.querySelectorAll('.create-file-name')).filter(e => e.getBoundingClientRect().width > 0).length"), 1);
          }
          if (name === "settings" && ratio === 1 && width === 900) {
            await keyboard("Tab", "Tab", 9);
            assert(await focused(), "explicit keyboard focus not visible");
            for (const [labelText, fn] of [["Playback", "playback"], ["Network", "network"], ["Call", "call"], ["Storage", "storage"], ["Connected Services", "providers"], ["Browser setup", "browser"], ["Phone remote", "phone"], ["Privacy", "privacy"], ["Diagnostics", "diagnostics"]]) {
              await js("Array.from(document.querySelectorAll('[aria-label=\u0022Settings sections\u0022] button')).find(b => b.textContent.trim() === " + JSON.stringify(labelText) + ").click()");
              await wait(() => js("Boolean(document.querySelector('[data-testid=settings-section-title-" + fn + "]'))"), "settings " + fn);
            }
          }
          if (ratio === 1 && [900, 1440].includes(width)) {
            const { data } = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
            await writeFile(path.join(destination, label + ".png"), Buffer.from(data, "base64"));
          }
          records.push({ name, theme, width, height, ratio });
        }
      }
    }
    assert.equal(canaryRequests, 0, "Chromium reached a non-fixture loopback listener");
    await writeFile(path.join(destination, "matrix.json"), JSON.stringify(records, null, 2) + "\n");
    console.log("M31B visual fixture matrix: " + records.length + " cases passed");
  }, async () => cleanupVisualSteps([
    async () => {
      try {
        await retireVisualBrowser(watched, { graceful: control ? () => control.send("Browser.close") : undefined });
        await profile.remove();
      } finally {
        control?.close();
      }
    },
    async () => {
      http?.closeAllConnections();
      http?.close();
      await server?.close();
    },
    async () => {
      canary?.closeAllConnections();
      canary?.close();
      deny?.close();
    },
  ]), async (error) => {
    // Preserve the original error before teardown can encounter its own issue.
    const diagnostic = error instanceof Error ? error.stack ?? error.message : String(error);
    console.error("M31B visual failed at " + stage + ": " + diagnostic);
    await writeFile(path.join(destination, "failure.json"), JSON.stringify({
      stage, diagnostic, completedCases: records, chromiumStderr,
    }, null, 2) + "\n");
  });
}

async function managedLocalExecutable() {
  const scratch = await realpath(path.resolve("target/tmp"));
  assert(process.platform === "darwin" && scratch.startsWith("/Volumes/T7 Shield/"),
    "Local visual evidence requires managed Mac Chromium and T7 scratch.");
  const cache = await realpath(process.env.PLAYWRIGHT_BROWSERS_PATH ?? "");
  const temp = await realpath(os.tmpdir());
  const module = await realpath(process.env.MP_MANAGED_PLAYWRIGHT_ENTRY ?? "");
  assert(cache.startsWith(scratch + path.sep) && temp.startsWith(scratch + path.sep) &&
    module.startsWith("/Volumes/T7 Shield/") && module.endsWith("/playwright/index.mjs"),
    "Worker profile, package and managed Chromium must be owned test assets on T7.");
  const { chromium } = await import(pathToFileURL(module).href);
  try {
    const executable = await realpath(chromium.executablePath());
    assert(executable.startsWith(cache + path.sep + "chromium-"),
      "Refusing an executable outside the dedicated managed Chromium cache.");
    return executable;
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }
  // Playwright's official --only-shell archive uses the same pinned Chromium
  // revision but is smaller. Resolve the known compiled Mac ARM64 location;
  // never look on PATH or fall back to an installed/user Chrome.
  assert(process.arch === "arm64", "No owned managed Chromium executable.");
  const browserIndex = JSON.parse(await readFile(path.join(path.dirname(module), "../playwright-core/browsers.json"), "utf8"));
  const shell = browserIndex.browsers.find(({ name }) => name === "chromium-headless-shell");
  assert(/^\d+$/.test(shell?.revision ?? ""), "Missing pinned Chromium shell revision.");
  const ownedShell = path.join(cache, "chromium_headless_shell-" + shell.revision);
  const executable = await realpath(path.join(ownedShell, "chrome-headless-shell-mac-arm64/chrome-headless-shell"));
  assert(executable.startsWith(ownedShell + path.sep), "Refusing a shell outside the dedicated managed Chromium cache.");
  return executable;
}

const hosted = process.env.GITHUB_ACTIONS === "true" && process.env.RUNNER_ENVIRONMENT === "github-hosted";
const localManaged = process.argv[3] === "--managed-local";
if ((!hosted && !localManaged) || (hosted && localManaged)) {
  throw new Error("Movie Party visual fixtures require GitHub-hosted Chrome or explicit T7-managed Mac tooling.");
}
const browserPath = localManaged ? await managedLocalExecutable() : process.env.MP_THEME_CHROME ?? "google-chrome";
const destination = path.resolve(process.argv[2] ?? "target/m31b-visual");
await mkdir(destination, { recursive: true });
await matrix(browserPath, destination);
