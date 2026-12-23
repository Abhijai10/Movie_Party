// Run with the existing Playwright installation and a compatible locally installed Chromium.
// Only generated Chromium devices, ephemeral browser context and a loopback Vite service.
import assert from "node:assert/strict";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { createServer } from "vite";
const { chromium } = await import(pathToFileURL(process.env.MP_PLAYWRIGHT_MODULE).href);
const server = await createServer({
  root: process.cwd(),
  configFile: false,
  envFile: false,
  cacheDir: path.join(process.env.TMPDIR, "vite-m36c-call"),
  clearScreen: false,
  logLevel: "error",
  server: { host: "127.0.0.1", port: 0, hmr: false, watch: null },
});
let browser;
try {
  await server.listen();
  const port = server.httpServer.address().port,
    origin = "http://127.0.0.1:" + port;
  browser = await chromium.launch({
    executablePath: process.env.MP_CHROMIUM,
    headless: true,
    chromiumSandbox: true,
    args: [
      "--disable-background-networking",
      "--disable-sync",
      "--use-mock-keychain",
      "--use-fake-ui-for-media-stream",
      "--use-fake-device-for-media-stream",
      "--autoplay-policy=no-user-gesture-required",
    ],
  });
  const context = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  await context.grantPermissions(["microphone", "camera"], { origin });
  await context.route("**/*", (r) =>
    r
      .request()
      .url()
      .startsWith(origin + "/")
      ? r.continue()
      : r.abort(),
  );
  await context.addInitScript(() => {
    const original = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
    window.proofCapture = [];
    window.proofPC = [];
    window.proofTracks = [];
    const Base = window.RTCPeerConnection;
    window.RTCPeerConnection = class extends Base {
      constructor(config) {
        super(config);
        window.proofPC.push(this);
      }
    };
    navigator.mediaDevices.getUserMedia = async (...args) => {
      window.proofCapture.push(args[0]);
      if (window.denyNextMedia) {
        window.denyNextMedia = false;
        throw new DOMException("Generated denial", "NotAllowedError");
      }
      if (window.holdNextMedia) {
        window.holdNextMedia = false;
        await new Promise((r) => {
          window.releaseMedia = r;
        });
      }
      // For the explicit source-loss test only: a real browser-owned, synthetic
      // MediaStreamTrack source whose producer can finish. Closing its Writable
      // signals end-of-source to all consumers, including the track's clone.
      // Never synthesize an "ended" event or call stop() on the consumer.
      if (window.controlSourceLoss) {
        const tracks = [];
        for (const kind of ["audio", "video"]) {
          if (!args[0]?.[kind]) continue;
          const source = new MediaStreamTrackGenerator({ kind });
          const writer = source.writable.getWriter();
          const consumer = source.clone();
          window.sourceEnds.push(async () => {
            await writer.close();
            writer.releaseLock();
          });
          tracks.push(consumer);
        }
        window.proofTracks.push(...tracks);
        return new MediaStream(tracks);
      }
      const stream = await original(...args);
      window.proofTracks.push(...stream.getTracks());
      return stream;
    };
  });
  const y = await context.newPage();
  await y.goto(origin + "/src/test-ui/m36c-youtube.html");
  await y.waitForSelector('iframe[title="YouTube video player"]', { state: "attached" });
  const frame = await y.locator('iframe[title="YouTube video player"]').elementHandle();
  await y.locator("#promote").click();
  await y.locator("#fullscreen").click();
  await y.waitForFunction(() => !!document.fullscreenElement);
  assert.equal(await frame.evaluate((el) => el.isConnected), true);
  await y.locator("#windowed").click();
  await y.waitForFunction(() => !document.fullscreenElement);
  assert.equal(await frame.evaluate((el) => el.isConnected), true);
  const fallback = y.getByRole("button", { name: /managed chromium/i });
  await fallback.click();
  await y
    .getByText(/Managed Chromium could not open this video/i)
    .first()
    .waitFor({ timeout: 6000 });
  assert.equal(await frame.evaluate((el) => el.isConnected), true);
  await fallback.click();
  await y.waitForSelector('iframe[title="YouTube video player"]', { state: "detached" });
  await y.locator("#stats").click();
  assert.deepEqual(JSON.parse(await y.locator("#stats").textContent()), {
    attaches: 1,
    detaches: 1,
    launch: 2,
  });
  await y.close();
  console.log(
    "StrictMode preview promoted: one physical iframe, failed user-selected handoff retained it, successful retry detached exactly once",
  );
  const a = await context.newPage(),
    b = await context.newPage();
  const pages = [a, b],
    errors = [];
  for (const page of pages)
    page.on("pageerror", (err) => {
      errors.push(err.message);
      console.error(
        "Generated fixture page error:",
        err.stack?.split("\n").slice(0, 5).join("\n") ?? err.message,
      );
    });
  for (const [i, page] of pages.entries())
    await page.goto(origin + "/src/test-ui/m36c-call.html?side=" + (i ? "guest" : "host"));
  async function stage(p, n) {
    if (n === "privacy" || n === "ghost") {
      await p.keyboard.press("Control+Shift+" + (n === "privacy" ? "P" : "M"));
      return;
    }
    await p.locator('[data-stage="' + n + '"]').evaluate((el) => el.click());
  }
  async function wait(p, selector) {
    try {
      await p.waitForSelector(selector, { state: "attached", timeout: 16000 });
    } catch (error) {
      for (const page of pages)
        console.error(
          "Local generated RTC lanes:",
          JSON.stringify(
            await page.evaluate(async () => {
              const pc = window.proofPC.at(-1);
              const report = pc ? Array.from((await pc.getStats()).values()) : [];
              return {
                connections: window.proofPC.map((p) => [
                  p.signalingState,
                  p.connectionState,
                  p.iceConnectionState,
                  p.iceGatheringState,
                ]),
                transport: report
                  .filter((r) => r.type === "transport")
                  .map((r) => [r.iceState, r.dtlsState]),
                candidateCounts: ["local-candidate", "remote-candidate"].map(
                  (t) => report.filter((r) => r.type === t).length,
                ),

                ready: document.querySelector("#proof")?.dataset.state,
                audio: document.querySelector("#proof")?.dataset.audio,
                video: document.querySelector("#proof")?.dataset.video,
                lanes: pc
                  ?.getTransceivers()
                  .map((t) => [
                    t.mid,
                    t.currentDirection,
                    t.sender.track?.kind,
                    t.sender.track?.enabled,
                    t.receiver.track?.kind,
                    t.receiver.track?.muted,
                  ]),
                packetCounts: report
                  .filter((r) => r.type === "outbound-rtp" || r.type === "inbound-rtp")
                  .map((r) => [r.type, r.kind, r.packetsSent ?? r.packetsReceived]),
              };
            }),
          ),
        );
      throw error;
    }
  }
  const stats = (p) =>
    p.evaluate(() => ({
      capture: window.proofCapture.length,
      pc: window.proofPC.length,
      audio: document.querySelectorAll("audio").length,
      local: document.querySelector("#proof")?.dataset.local,
      state: document.querySelector("#proof")?.dataset.state,
      tracks: window.proofPC
        .at(-1)
        ?.getReceivers()
        .map((r) => [r.track?.kind, r.track?.readyState, r.track?.muted]),
    }));
  for (const p of pages) await stage(p, "connect");
  for (const p of pages) await wait(p, '#proof[data-state="connected"]');
  for (const p of pages) {
    await p.getByRole("button", { name: "Start voice", exact: true }).click();
    await wait(p, '#proof[data-mic="true"]');
    await p.getByRole("button", { name: "Camera on", exact: true }).click();
    await wait(p, '#proof[data-cam="true"]');
  }
  for (const p of pages) await wait(p, '#proof[data-audio="1"][data-video="1"]');
  // Poll in the Node harness, awaiting getStats(). The accepted report is the
  // same one printed, not a second sample or an unresolved Promise predicate.
  async function proveInbound(p, expectedTotal) {
    const deadline = Date.now() + 16000;
    let sample;
    do {
      sample = await p.evaluate(async () => {
        const pc = window.proofPC.at(-1);
        const inbound = Array.from((await pc.getStats()).values()).filter(
          (r) => r.type === "inbound-rtp",
        );
        return {
          total: window.proofPC.length,
          live: window.proofPC.filter((x) => x.connectionState !== "closed").length,
          connected: pc.connectionState === "connected",
          audio: Math.max(
            0,
            ...inbound.filter((r) => r.kind === "audio").map((r) => r.packetsReceived ?? 0),
          ),
          video: Math.max(
            0,
            ...inbound.filter((r) => r.kind === "video").map((r) => r.framesDecoded ?? 0),
          ),
        };
      });
      if (
        sample.total === expectedTotal &&
        sample.live === 1 &&
        sample.connected &&
        sample.audio > 0 &&
        sample.video > 0
      )
        return sample;
      await new Promise((resolve) => setTimeout(resolve, 75));
    } while (Date.now() < deadline);
    assert.fail(
      "Current physical transport did not receive two-way media: " + JSON.stringify(sample),
    );
  }
  for (const p of pages) console.log("Initial transport received media", await proveInbound(p, 1));
  const base = await Promise.all(pages.map(stats));
  for (const s of base) {
    assert.equal(s.capture, 2);
    assert.equal(s.audio, 1);
    assert.equal(s.pc, 1);
  }
  for (const n of ["READY", "CINEMA", "buffer", "pause", "replace", "LOBBY", "ghost", "ghost"]) {
    for (const p of pages) await stage(p, n);
    for (const [i, p] of pages.entries()) {
      await wait(p, '#proof[data-state="connected"][data-audio="1"][data-video="1"]');
      const s = await stats(p);
      assert.equal(s.capture, base[i].capture);
      assert.equal(s.pc, 1);
      assert.equal(s.audio, 1);
      assert.equal(s.local, base[i].local);
    }
    if (n === "CINEMA") {
      const video = a.locator(".camera-card .camera-remote-video");
      await video.waitFor({ state: "visible" });
      const actualPosition = () =>
        a.evaluate(() => {
          const tile = document.querySelector(".camera-card").getBoundingClientRect();
          const player = document.querySelector(".camera-remote-video");
          const visibleMode = document
            .querySelector('[data-testid="room-ghost-mode"]')
            .getBoundingClientRect();
          const intersects =
            tile.left < visibleMode.right &&
            tile.right > visibleMode.left &&
            tile.top < visibleMode.bottom &&
            tile.bottom > visibleMode.top;
          return {
            fits:
              tile.left >= 0 &&
              tile.top >= 0 &&
              tile.right <= innerWidth + 1 &&
              tile.bottom <= innerHeight + 1,
            intersects,
            remote: player.srcObject?.getVideoTracks()?.[0]?.id,
            receiver: window.proofPC
              .at(-1)
              .getReceivers()
              .find((r) => r.track.kind === "video")?.track.id,
          };
        });
      const placement = await actualPosition();
      assert.equal(placement.fits, true);
      assert.equal(placement.intersects, false);
      assert.ok(placement.remote);
      assert.equal(placement.remote, placement.receiver);
      const ghost = a.getByRole("button", { name: "Ghost Mode", exact: true });
      await ghost.click();
      await video.waitFor({ state: "detached" });
      await a.getByRole("button", { name: "Exit Ghost Mode", exact: true }).click();
      await video.waitFor({ state: "visible" });
      assert.equal((await actualPosition()).remote, placement.remote);
      assert.equal((await stats(a)).capture, base[0].capture);
      console.log(
        "Visible Cinema Ghost button removes and restores the exact physical receiver tile without covering the mode control or reacquiring capture",
      );
    }
    console.log(
      "call retained:",
      n,
      "2 independent renderers; 1 audio+PC and 2 explicit acquisitions each",
    );
  }
  await stage(a, "privacy");
  await wait(a, '#proof[data-state="none"][data-cam="false"][data-mic="false"]');
  assert.equal((await stats(a)).audio, 0);
  await stage(a, "privacy");
  await wait(a, '#proof[data-state="connected"][data-cam="false"][data-mic="false"]');
  assert.equal((await stats(a)).capture, 2);
  await a.evaluate(() => {
    window.holdNextMedia = true;
  });
  await a.getByRole("button", { name: "Start voice", exact: true }).click();
  await wait(a, '#proof[data-pending="true"][data-native-mic="false"][data-mic="false"]');
  await a.waitForFunction(() => typeof window.releaseMedia === "function");
  await stage(a, "privacy");
  await a.evaluate(() => window.releaseMedia());
  await a.waitForFunction(
    () =>
      window.proofTracks.length === 3 && window.proofTracks.every((t) => t.readyState === "ended"),
  );
  await stage(a, "privacy");
  await wait(a, '#proof[data-state="connected"][data-native-mic="false"][data-mic="false"]');
  await a.evaluate(() => {
    window.denyNextMedia = true;
  });
  await a.getByRole("button", { name: "Start voice", exact: true }).click();
  await a
    .getByText(/device is off|camera or microphone access is off/i)
    .first()
    .waitFor();
  await wait(a, '#proof[data-pending="false"][data-native-mic="false"][data-mic="false"]');
  await a.getByRole("button", { name: "Start voice", exact: true }).click();
  await wait(a, '#proof[data-native-mic="true"][data-mic="true"]');
  await b.getByRole("button", { name: "Mute microphone", exact: true }).click();
  await wait(b, '#proof[data-mic="false"][data-native-mic="false"]');
  await b.getByRole("button", { name: "Camera off", exact: true }).click();
  await wait(b, '#proof[data-cam="false"][data-native-cam="false"]');
  await b.evaluate(() => {
    window.controlSourceLoss = true;
    window.sourceEnds = [];
  });
  await b.getByRole("button", { name: "Start voice", exact: true }).click();
  await wait(b, '#proof[data-mic="true"][data-native-mic="true"]');
  await b.getByRole("button", { name: "Camera on", exact: true }).click();
  await wait(b, '#proof[data-cam="true"][data-native-cam="true"]');
  const beforeLoss = await stats(b);
  const lostTracks = await b.evaluate(() => {
    window.lostTracks = window.proofTracks.filter((track) => track.readyState === "live");
    window.trustedEnds = [];
    window.lostTracks.forEach((track) =>
      track.addEventListener(
        "ended",
        (event) => window.trustedEnds.push({ kind: track.kind, trusted: event.isTrusted }),
        { once: true },
      ),
    );
    return window.lostTracks.map((t) => t.kind).sort();
  });
  assert.deepEqual(lostTracks, ["audio", "video"]);
  await b.evaluate(async () => {
    await Promise.all(window.sourceEnds.map((end) => end()));
  });
  await b.waitForFunction(() => window.trustedEnds.length === 2, null, { timeout: 7000 });
  const ended = await b.evaluate(() => window.trustedEnds.map((e) => [e.kind, e.trusted]).sort());
  assert.deepEqual(ended, [
    ["audio", true],
    ["video", true],
  ]);
  await wait(
    b,
    '#proof[data-state="connected"][data-mic="false"][data-cam="false"][data-native-mic="false"][data-native-cam="false"]',
  );
  await b.getByRole("button", { name: "Start voice", exact: true }).waitFor();
  await b.getByRole("button", { name: "Camera on", exact: true }).waitFor();
  await b.waitForFunction(() =>
    window.proofPC
      .at(-1)
      .getSenders()
      .every((s) => !s.track),
  );
  await b.evaluate(() => {
    window.controlSourceLoss = false;
  });
  assert.equal((await stats(b)).capture, beforeLoss.capture);
  console.log(
    "Both synthetic producers ended: trusted events, matching control and native-intent-off states, senders empty; capture count unchanged",
  );
  await stage(b, "CINEMA");
  await b.getByRole("button", { name: "Privacy Mode", exact: true }).click();
  await wait(b, '#proof[data-state="none"]');
  await b.getByRole("button", { name: "Exit Privacy Mode", exact: true }).click();
  await wait(b, '#proof[data-state="connected"][data-mic="false"][data-cam="false"]');
  assert.equal((await stats(b)).capture, beforeLoss.capture);
  await stage(b, "LOBBY");
  await b.getByRole("button", { name: "Camera on", exact: true }).click();
  await wait(b, '#proof[data-native-cam="true"][data-cam="true"][data-mic="false"]');
  // Restore other tracks only by explicit user actions, then assert that the
  // last physical transport (not a retained receiver from an older session)
  // delivers audio and decodes new video at BOTH renderers after repeated exits.
  await a.getByRole("button", { name: "Camera on", exact: true }).click();
  await b.getByRole("button", { name: "Start voice", exact: true }).click();
  for (const p of pages) console.log("Final replacement received media", await proveInbound(p, 4));
  console.log(
    "Browser-generated trusted audio+video ended on synthetic source loss: UI/native intent OFF, both RTP senders detached, call alive; visible Privacy exit remained receive-only; explicit camera reacquire restored camera alone",
  );
  assert.deepEqual(errors, []);
  console.log(
    "delayed capture during Privacy released; denial stayed off; explicit reacquire passed",
  );
  console.log("privacy release, receive-only rejoin, no automatic hardware reacquisition: passed");
} finally {
  await browser?.close();
  await server.close();
}
