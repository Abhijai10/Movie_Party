
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { once } from "node:events";
import path from "node:path";
import os from "node:os";
import { createServer } from "vite";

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

async function connect(url) {
  const socket = new WebSocket(url);
  await Promise.race([once(socket, "open"), sleep(10_000).then(() => { throw new Error("DevTools socket did not open"); })]);
  let next = 0;
  const pending = new Map();
  socket.addEventListener("message", ({ data }) => {
    const msg = JSON.parse(data);
    const callback = pending.get(msg.id);
    if (callback) callback(msg);
  });
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++next;
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(new Error(method + " timed out"));
    }, 15_000);
    pending.set(id, (message) => {
      clearTimeout(timer);
      pending.delete(id);
      if (message.error) reject(new Error(method + ": " + message.error.message)); else resolve(message.result);
    });
    socket.send(JSON.stringify({ id, method, params }));
  });
  return { send, close: () => socket.close() };
}

async function matrix(chromePath, destination) {
  const profile = await mkdtemp(path.join(os.tmpdir(), "mp-m31b-"));
  let server, chrome, browser;
  try {
    // Virtual test root only. No application accounts, auth state or launchers.
    server = await createServer({ configFile: false, envFile: false, server: { host: "127.0.0.1", port: 0, hmr: false }, clearScreen: false });
    await server.listen();
    const address = server.httpServer.address();
    assert(address && typeof address !== "string");
    const base = "http://127.0.0.1:" + address.port;
    chrome = spawn(chromePath, [
      "--headless=new", "--remote-debugging-port=0", "--remote-debugging-address=127.0.0.1",
      "--user-data-dir=" + profile, "--no-first-run", "--no-default-browser-check",
      "--disable-background-networking", "--disable-sync", "--use-mock-keychain", "about:blank",
    ], { stdio: "ignore" });
    let launchError;
    chrome.once("error", (error) => { launchError = error; });
    const portFile = path.join(profile, "DevToolsActivePort");
    const port = await wait(async () => {
      if (launchError) throw launchError;
      if (chrome.exitCode !== null) throw new Error("Hosted Chrome exited: " + chrome.exitCode);
      return readFile(portFile, "utf8").then((body) => Number(body.split("\n")[0]), () => null);
    }, "ephemeral Chromium port");
    const page = await wait(async () => {
      const targets = await fetch("http://127.0.0.1:" + port + "/json/list").then((response) => response.json());
      return targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl);
    }, "Chromium page");
    browser = await connect(page.webSocketDebuggerUrl);
    const { send } = browser;
    await send("Page.enable");
    await send("Runtime.enable");
    await send("Network.enable");
    // A fixture never goes off loopback. In particular, poster/official media
    // addresses are not fetched even if an existing fixture offers them.
    await send("Network.setBlockedURLs", { urls: ["https://*"] });
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    const js = async (expression) => {
      const answer = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (answer.exceptionDetails) throw new Error(answer.exceptionDetails.exception?.description ?? answer.exceptionDetails.text);
      return answer.result.value;
    };
    const navigate = async (name, route, selector) => {
      await send("Page.navigate", { url: base + "/src/test-ui/" + route });
      await wait(async () => js("location.href === " + JSON.stringify(base + "/src/test-ui/" + route) +
        " && !!document.querySelector(" + JSON.stringify(selector) + ")").catch(() => false), name + " fixture mount");
      await js("document.fonts.ready.then(() => true)");
    };
    const click = (selector) => js("document.querySelector(" + JSON.stringify(selector) + ").click()");
    const keyboard = async (key, code, virtual) => {
      await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key, code, windowsVirtualKeyCode: virtual });
      await send("Input.dispatchKeyEvent", { type: "keyUp", key, code, windowsVirtualKeyCode: virtual });
    };
    const focused = () => js("document.activeElement?.matches(':focus-visible') && getComputedStyle(document.activeElement).outlineStyle !== 'none'");

    await navigate("bootstrap", "home.html", "[data-testid=home-theme-toggle]");
    await js("localStorage.removeItem('movie-party.theme')");
    await navigate("default", "m31b.html", "[aria-labelledby=loading-title]");
    assert.equal(await js("document.documentElement.dataset.theme"), "dark");
    await navigate("theme toggle", "home.html", "[data-testid=home-theme-toggle]");
    await js("window.__homeBefore = document.querySelector('[data-testid=home-screen]')");
    await click("[data-testid=home-theme-toggle]");
    assert.equal(await js("document.documentElement.dataset.theme"), "light");
    assert(await js("window.__homeBefore === document.querySelector('[data-testid=home-screen]')"), "home element remounted");
    await navigate("theme restored", ownFixture("settings"), "[data-testid=settings-general]");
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
    assert(await textIn("[aria-label='Public YouTube video']", "Only eligible embeds play"));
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
    await wait(() => js("document.documentElement.dataset.theme === 'light'"), "phone theme restored");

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

    const records = [];
    for (const [width, height, ratio] of windows) {
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: ratio, mobile: false });
      for (const theme of ["dark", "light"]) {
        await js("localStorage.setItem('movie-party.theme'," + JSON.stringify(theme) + ")");
        for (const [name, route, selector] of scenes) {
          await navigate(name, route, selector);
          // Older preexisting fixture documents don't have the desktop bootstrap.
          // Drive exactly the same root attribute that the settings controls change.
          await js("document.documentElement.dataset.theme = " + JSON.stringify(theme));
          const label = [name, theme, width + "x" + height, ratio].join("-");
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
    await writeFile(path.join(destination, "matrix.json"), JSON.stringify(records, null, 2) + "\n");
    console.log("M31B visual fixture matrix: " + records.length + " cases passed");
  } finally {
    browser?.close();
    if (chrome?.pid && chrome.exitCode === null) {
      chrome.kill("SIGTERM");
      await Promise.race([once(chrome, "exit"), sleep(2500)]);
      if (chrome.exitCode === null && chrome.signalCode === null) chrome.kill("SIGKILL");
    }
    await server?.close();
    await rm(profile, { recursive: true, force: true });
  }
}

if (process.env.GITHUB_ACTIONS !== "true" || process.env.RUNNER_ENVIRONMENT !== "github-hosted") {
  throw new Error("Movie Party visual fixtures only run on a GitHub-hosted disposable runner.");
}
const browserPath = process.env.MP_THEME_CHROME ?? "google-chrome";
const destination = path.resolve(process.argv[2] ?? "target/m31b-visual");
await mkdir(destination, { recursive: true });
await matrix(browserPath, destination);
