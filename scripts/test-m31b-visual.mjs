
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
    assert.equal(await js("Array.from(document.querySelectorAll('.streaming-setup button')).find(b => b.textContent.trim() === 'Check in room')?.disabled"), true);
    await js(`(() => {
      const input = document.querySelector('[aria-label="Public YouTube video"] input');
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, 'https://www.youtube.com/watch?v=abcdefghijk');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    await clickText("Check in room");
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
