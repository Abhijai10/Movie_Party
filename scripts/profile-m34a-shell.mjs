// Isolated optional local profiler. Uses existing *managed* WebKit on T7, no system browser or native IPC.
// MP_PLAYWRIGHT_MODULE=/verified/playwright/index.mjs PLAYWRIGHT_BROWSERS_PATH=/verified/managed
//   node scripts/profile-m34a-shell.mjs /exact/baseline/dist /exact/candidate/dist [--reverse]
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { constants, accessSync, createReadStream } from "node:fs";
import { stat } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, resolve, sep } from "node:path";
import { performance } from "node:perf_hooks";
import { pathToFileURL } from "node:url";
import { providerRoomSnapshot } from "../src/test-ui/room-fixture-state.ts";

const [a, b, order] = process.argv.slice(2);
assert(order === undefined || order === "--reverse");
const managedRoot = process.env.PLAYWRIGHT_BROWSERS_PATH;
const module = process.env.MP_PLAYWRIGHT_MODULE;
const t7 = "/Volumes/T7 Shield/";
assert(a?.startsWith(t7) && b?.startsWith(t7) && managedRoot?.startsWith(t7) && module?.startsWith(t7) &&
  tmpdir().startsWith(t7), "Supply exact baseline/candidate, owned T7 temp and an existing managed WebKit.");
const { webkit } = await import(pathToFileURL(module).href);
const executable = webkit.executablePath();
assert(executable.startsWith(resolve(managedRoot) + sep));
accessSync(executable, constants.X_OK);
for (const path of [a, b]) accessSync(resolve(path, "index.html"), constants.R_OK);

const snapshot = {
  ...providerRoomSnapshot,
  screen: "HOME",
  room: { ...providerRoomSnapshot.room, active: false, roomId: null, role: null, state: "IDLE" },
  participants: [],
  network: { ...providerRoomSnapshot.network, connected: false },
  sync: { ...providerRoomSnapshot.sync, roomState: "IDLE" },
  provider: null, providerContent: null,
  playback: { ...providerRoomSnapshot.playback, adapter: "none", capabilities: [] },
};
const types = {
  ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml",
  ".woff2": "font/woff2", ".webp": "image/webp", ".png": "image/png",
};
const pause = (ms) => new Promise((done) => setTimeout(done, ms));
const round = (n) => Math.round(n * 100) / 100;
const metric = (xs) => {
  assert(xs.length);
  const sorted = [...xs].sort((x, y) => x - y);
  return { median: round(sorted[Math.floor(sorted.length / 2)]), min: round(sorted[0]), max: round(sorted.at(-1)) };
};
function cpuSeconds(time) {
  return time.split(":").reduce((seconds, part) => seconds * 60 + Number(part), 0);
}
function browserTree(root) {
  // Count/sum only the owned browser PID and verified descendants, not unrelated system WebKit services.
  const source = execFileSync("/bin/ps", ["-axo", "pid=,ppid=,rss=,time="], { encoding: "utf8" });
  const rows = source.trim().split("\n").map((line) => line.trim().split(/\s+/))
    .map(([pid, parent, rss, cpu]) => ({ pid: +pid, parent: +parent, rss: +rss, cpu: cpuSeconds(cpu) }));
  const owned = new Set([root]);
  for (;;) {
    const before = owned.size;
    for (const row of rows) if (owned.has(row.parent)) owned.add(row.pid);
    if (before === owned.size) break;
  }
  return rows.filter(({ pid }) => owned.has(pid));
}
function processSample(pid) {
  const tree = browserTree(pid);
  assert(tree.length, "The owned managed browser disconnected.");
  return { pids: tree.map((p) => p.pid).sort(), count: tree.length,
    rssMiB: round(tree.reduce((sum, p) => sum + p.rss, 0) / 1024),
    cpu: tree.reduce((sum, p) => sum + p.cpu, 0), at: performance.now() };
}
const serverFor = (base) => createServer(async (req, res) => {
  let file;
  try {
    const pathname = new URL(req.url, "http://127.0.0.1").pathname;
    file = resolve(base, "." + decodeURIComponent(pathname));
    if (file === base) file = resolve(base, "index.html");
    if (!file.startsWith(base + sep) || !(await stat(file)).isFile()) throw new Error();
    res.writeHead(200, { "Content-Type": types[extname(file)] ?? "application/octet-stream",
      "Cache-Control": "no-store" });
  } catch {
    res.writeHead(404);
    res.end("Owned fixture only");
    return;
  }
  const read = createReadStream(file);
  read.on("error", () => res.destroy());
  read.pipe(res);
});
const servers = { baseline: serverFor(resolve(a)), candidate: serverFor(resolve(b)) };


function instrument(initial) {
  const commits = [];
  const received = [];
  const unknown = [];
  const callbacks = new Map();
  let id = 0;
  let revision = initial.revision;

  // Root commits, not speculative/concurrent render attempts or component invocation counts.
  window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
    supportsFiber: true, inject: () => 1,
    onCommitFiberRoot: () => commits.push(performance.now()),
  };
  const markHome = new MutationObserver(() => {
    if (!document.querySelector("[data-testid=home-screen]")) return;
    window.__moviePerf.homeMountedMs = performance.now();
    requestAnimationFrame(() => requestAnimationFrame(() => {
      window.__moviePerf.homeFrameProxyMs = performance.now();
    }));
    markHome.disconnect();
  });
  markHome.observe(document, { childList: true, subtree: true });
  window.__moviePerf = {
    received, commits, unknown, homeMountedMs: null, homeFrameProxyMs: null,
    feed(fresh) {
      if (fresh) revision++;
      const target = received.find((entry) => entry.event === "app_snapshot_pushed");
      if (!target) throw new Error("The app did not install its real snapshot listener.");
      const callback = callbacks.get(target.handler);
      if (!callback) throw new Error("Snapshot callback not installed.");
      callback({ event: target.event, id: target.handler, payload: { ...initial, revision } });
    },
  };
  localStorage.setItem("mp_first_run_complete", "1");
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
    transformCallback: (callback) => { const next = ++id; callbacks.set(next, callback); return next; },
    unregisterCallback: (callbackId) => callbacks.delete(callbackId),
    invoke: async (name, args) => {
      switch (name) {
        case "plugin:event|listen": received.push(args); return args.handler;
        case "plugin:event|unlisten":
        case "init_listener": return null;
        case "get_app_snapshot": return initial;
        case "get_tailscale_readiness": return {
          state: "READY", code: null, ip: "127.0.0.1", deviceName: "synthetic", message: "",
        };
        case "list_pending_deep_links": return { revision: 0, links: [] };
        case "get_provider_capabilities":
        case "list_schedules":
        case "refresh_continue_watching":
        case "list_friends":
        case "list_resume_candidates":
        case "list_continue_watching": return [];
        default: unknown.push(name); throw new Error("Unbound synthetic command");
      }
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
}

let browserServer;
let browser;
let deadline;
try {
  for (const server of Object.values(servers)) {
    await new Promise((done, fail) => {
      server.once("error", fail);
      server.listen(0, "127.0.0.1", done);
    });
  }
  deadline = setTimeout(() => {
    void browserServer?.kill();
    for (const server of Object.values(servers)) server.closeAllConnections();
  }, 75_000);
  const launchStart = performance.now();
  browserServer = await webkit.launchServer({ host: "127.0.0.1", headless: true, timeout: 15_000 });
  browser = await webkit.connect(browserServer.wsEndpoint(), { timeout: 10_000 });
  const processConnectMs = round(performance.now() - launchStart);
  const pid = browserServer.process().pid;
  console.log(JSON.stringify({ processConnectMs, browserVersion: browser.version(), basePid: pid, load: execFileSync("/usr/sbin/sysctl", ["-n", "vm.loadavg"], { encoding: "utf8" }).trim() }));

  const all = { baseline: [], candidate: [] };
  const orderA = ["baseline", "candidate", "candidate", "baseline", "baseline", "candidate"];
  for (const kind of order === "--reverse" ? orderA.toReversed() : orderA) {
    const base = "http://127.0.0.1:" + servers[kind].address().port;
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 }, reducedMotion: "reduce", serviceWorkers: "block",
    });
    try {
      // No live content and no imported/copied browser or app session. Refuse all other requests.
      await context.route("**/*", async (route) => {
        if (new URL(route.request().url()).origin === base) await route.continue();
        else await route.abort();
      });
      await context.addInitScript(instrument, snapshot);
      const page = await context.newPage();
      const errors = [];
      page.on("pageerror", (error) => errors.push(error.message));
      await page.goto(base + "/", { waitUntil: "load", timeout: 10_000 });
      await page.waitForFunction(() => window.__moviePerf.homeFrameProxyMs !== null, undefined, { timeout: 10_000 });
      await pause(500);
      const boot = await page.evaluate(() => {
        const p = window.__moviePerf;
        return { homeMountedMs: p.homeMountedMs, homeFrameProxyMs: p.homeFrameProxyMs,
          fcpMs: performance.getEntriesByName("first-contentful-paint")[0]?.startTime ?? null,
          bootCommits: p.commits.length, unknown: [...p.unknown] };
      });
      assert(boot.bootCommits > 0, "No actual React root commit was observed.");
      assert.deepEqual(errors, []);
      assert.deepEqual(boot.unknown, [], "Unexpected unbound native IPC");
      const run = { ...boot, processCountAfterBoot: processSample(pid).count };
      if (all[kind].length === 0) {
        // Cold-cache navigation after process launch; eight-second foreground idle window (before the 15-second setup poll).
        const pre = processSample(pid);
        await pause(8_000);
        const post = processSample(pid);
        assert.deepEqual(pre.pids, post.pids, "Process set did not stay stable in the idle window.");
        run.idle = { ownedProcesses: post.count, rssMiB: [pre.rssMiB, post.rssMiB],
          aggregateCorePct: round(100 * (post.cpu - pre.cpu) / ((post.at - pre.at) / 1000)) };
        run.idleRootCommits = await page.evaluate((start) => window.__moviePerf.commits.length - start, boot.bootCommits);
        // Twelve real events at the normal 5 Hz cadence, then twelve exact-revision duplicates.
        const before = await page.evaluate(() => window.__moviePerf.commits.length);
        for (let x = 0; x < 12; x++) {
          await page.evaluate(() => window.__moviePerf.feed(true));
          await pause(200);
        }
        const afterFresh = await page.evaluate(() => window.__moviePerf.commits.length);
        for (let x = 0; x < 12; x++) {
          await page.evaluate(() => window.__moviePerf.feed(false));
          await pause(200);
        }
        run.freshRootCommits = afterFresh - before;
        run.duplicateRootCommits = await page.evaluate((start) => window.__moviePerf.commits.length - start, afterFresh);
        assert.equal(run.duplicateRootCommits, 0);
        assert.deepEqual(errors, []);
      }
      all[kind].push(run);
      console.log(JSON.stringify({ kind, run }));
    } finally { await context.close(); }
  }
  for (const [kind, runs] of Object.entries(all)) {
    const paint = runs.map((r) => r.fcpMs).filter((v) => v !== null);
    console.log(JSON.stringify({ kind, homeMountedMs: metric(runs.map((r) => r.homeMountedMs)),
      homeFrameProxyMs: metric(runs.map((r) => r.homeFrameProxyMs)), fcpMs: paint.length ? metric(paint) : null }));
  }
} finally {
  clearTimeout(deadline);
  await browser?.close().catch(() => {});
  await browserServer?.close().catch(() => {});
  for (const server of Object.values(servers)) {
    server.closeAllConnections();
    server.close();
  }
}
