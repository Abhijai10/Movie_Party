// Production-minified test-only multi-entry fixture build. Same project Vite
// target, minifier, exact dependencies and identical source components as the
// release build, but synthetic IPC only and isolated loopback assets.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdtemp, readFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { build } from "vite";

const { chromium } = await import(pathToFileURL(process.env.MP_PLAYWRIGHT_MODULE).href);
const out = await mkdtemp(path.join(process.env.TMPDIR, "m37a-production-ui-"));
const fixtureRoot = "src/test-ui/";
const m31 = (view) => "m31b.html?view=" + view;
const scenes = [
  ["home.html", "[data-testid=home-screen]"],
  [m31("first"), "[data-testid=first-run]"],
  [m31("tailscale") + "&error=1", "[data-testid=tailscale-setup]"],
  ["friends.html", "[data-testid=friends-screen]"],
  ["watchlist.html", ".wl-screen"],
  ["discover.html", ".ds-shell"],
  [m31("schedule"), "[data-testid=schedule-screen]"],
  ["create.html?long=1", "[data-testid=upload-pick-btn]"],
  ["provider-content.html?theme-fixture=1", ".provider-chooser"],
  ["create.html?direct=1", ".create-shell"],
  ["join.html", "[data-testid=join-code-input]"],
  [m31("lobby"), ".lobby-screen"],
  [m31("ready"), "[data-testid=ready-back-btn]"],
  [m31("cinema"), ".reconnect-overlay"],
  [m31("settings"), "[data-testid=settings-general]"],
  [m31("end"), "[role=dialog]"],
  [m31("invite"), "[role=dialog]"],
  [m31("error"), "[data-testid=error-screen]"],
  [m31("loading"), "[aria-labelledby=loading-title]"],
];
const inputs = [...new Set(scenes.map(([route]) => path.resolve(fixtureRoot + route.split("?")[0])))];
await build({
  root: process.cwd(), configFile: path.resolve("vite.config.ts"), logLevel: "error",
  build: { outDir: out, emptyOutDir: false, rollupOptions: { input: inputs } },
});
const mime = {
  ".html": "text/html", ".js": "text/javascript", ".css": "text/css",
  ".json": "application/json", ".woff2": "font/woff2", ".png": "image/png",
  ".webp": "image/webp", ".svg": "image/svg+xml",
};
const server = createServer(async (req, res) => {
  try {
    const file = path.resolve(out, "." + new URL(req.url, "http://fixture").pathname);
    if (!file.startsWith(out + path.sep)) { res.writeHead(404).end(); return; }
    const content = await readFile(file);
    res.writeHead(200, { "content-type": mime[path.extname(file)] ?? "application/octet-stream" });
    res.end(content);
  } catch {
    res.writeHead(404).end();
  }
});
let browser;
try {
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const origin = "http://127.0.0.1:" + server.address().port;
  browser = await chromium.launch({
    executablePath: process.env.MP_CHROMIUM, headless: true, chromiumSandbox: true,
    args: ["--disable-background-networking", "--disable-sync", "--use-mock-keychain"],
  });
  let rendered = 0, linked = 0;
  for (const [viewport, theme] of [[{ width: 900, height: 600 }, "dark"], [{ width: 1280, height: 800 }, "light"]]) {
    const context = await browser.newContext({ viewport, reducedMotion: "reduce" });
    let denied = 0;
    await context.route("**/*", (r) => {
      if (r.request().url().startsWith(origin + "/")) return r.continue();
      denied++;
      return r.abort();
    });
    await context.addInitScript(({ origin, theme }) => {
      if (location.origin === origin) localStorage.setItem("movie-party.theme", theme);
    }, { origin, theme });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (e) => { errors.push(e.message); });
    for (const [route, selector] of scenes) {
      await page.goto(origin + "/" + fixtureRoot + route);
      await page.locator(selector).first().waitFor({ state: "visible" });
      const geometry = await page.evaluate(({ selector, theme }) => {
        document.documentElement.dataset.theme = theme;
        const root = document.querySelector("#root");
        const panel = document.querySelector(selector);
        const box = panel.getBoundingClientRect();
        return { background: getComputedStyle(root).backgroundColor,
          x: box.x, width: box.width, client: root.clientWidth, scroll: root.scrollWidth,
          reduced: matchMedia("(prefers-reduced-motion: reduce)").matches };
      }, { selector, theme });
      assert.equal(geometry.background, theme === "dark" ? "rgb(5, 5, 11)" : "rgb(250, 248, 244)", route);
      assert.ok(geometry.width > 0 && geometry.x >= -2 && geometry.x + geometry.width <= viewport.width + 2, route);
      assert.ok(geometry.scroll <= geometry.client + 2, "horizontal overflow: " + route);
      assert.ok(geometry.reduced, "reduced motion: " + route);
      rendered++;
    }

    // Actual minified ReadyCheckView, with deliberately expired unconfirmed
    // proposal, confirmed countdown ending, then actual native Play evidence.
    // No browser IPC beyond this owned synthetic fixture.
    await page.goto(origin + "/" + fixtureRoot + m31("ready-countdown"));
    await page.getByTestId("ready-back-btn").waitFor();
    const phase = (name) => page.evaluate((detail) =>
      window.dispatchEvent(new CustomEvent("m40a-countdown-evidence", { detail })), name);
    const note = page.getByTestId("m31b-fixture-note");
    assert.equal(await page.getByTestId("cinema-countdown").count(), 0);
    assert.equal(await note.textContent(), "");
    await phase("confirm");
    await page.getByTestId("cinema-countdown").waitFor();
    await page.waitForTimeout(400);
    assert.equal(await note.textContent(), "", "elapsed wall deadline is not an actual player commit");
    await phase("roomPlaying");
    await page.waitForTimeout(100);
    assert.equal(await note.textContent(), "", "canonical room alone cannot fake native decode");
    await phase("decoderPlaying");
    await page.waitForFunction(() => document.querySelector('[data-testid="m31b-fixture-note"]')?.textContent === "entered");
    await phase("decoderPlaying");
    await page.waitForTimeout(100);
    assert.equal(await note.textContent(), "entered", "actual native commit enters Cinema exactly once");
    console.log("Confirmed countdown + actual native Play fixture passed:", theme);
    // The same eight Paste Link journeys, now on actual minified assets.
    const priorDenied = denied;
    for (const [url, expectHint, chosen] of [
      ["https://media.example/movie.mp4?token=synthetic", "Native video candidate", "link"],
      ["https://media.example/extensionless", "Unrecognized address", "link"],
      ["https://www.youtube.com/watch?v=abcdefghijk", "Official YouTube", "youtube"],
      ["https://www.netflix.com/title/42", "No approved in-app player", "manualWebsite"],
      ["https://media.example/watch.html", "This is a webpage", "manualWebsite"],
      ["https://media.example/clear.m3u8", "Clear HLS candidate", "link"],
      ["https://media.example/clear.mpd", "DASH", null],
      ["https://user:pass@media.example/movie.mp4", "without sign-in details", null],
      ["https://cinejoy.pk/", "not an approved source", null],
      ["https://sub.cinejoy.pk/synthetic.mp4?fixture=private", "not an approved source", null],
    ]) {
      await page.goto(origin + "/" + fixtureRoot + "create.html?direct");
      const input = page.getByTestId("link-url-input");
      await input.fill(url);
      const hint = page.getByTestId("paste-link-route");
      await page.waitForFunction(text=>new RegExp(text,"i").test(document.querySelector('[data-testid="paste-link-route"]')?.textContent??""),expectHint);
      assert.match(await hint.textContent(), new RegExp(expectHint, "i"));
      assert.equal(await page.getByTestId("fixture-note").textContent(), "");
      const direct = page.getByTestId("prepare-cinema-btn");
      const manual = page.getByRole("button", { name: "Website room (manual playback)" });
      if (chosen === null) {
        assert.ok(await direct.isDisabled());
        assert.equal(await manual.count(), 0);
      } else {
        const button = chosen === "manualWebsite" ? manual : direct;
        await button.scrollIntoViewIfNeeded();
        const box = await button.boundingBox();
        assert.ok(box && box.y >= -1 && box.y + box.height <= viewport.height + 1);
        if (chosen === "youtube") assert.match(await button.textContent(), /Check YouTube/);
        await button.click();
        await page.waitForFunction((expected) => document.querySelector('[data-testid="fixture-note"]')?.textContent === expected, "create:" + chosen);
      }
      linked++;
    }
    assert.equal(denied, priorDenied, "link entry never tries an external origin");
    assert.deepEqual(errors, [], "minified route rendering and link actions");
    await context.close();
  }
  console.log("M37A_PRODUCTION_UI", { rendered, linked, themes: 2, output: out });
} finally {
  await browser?.close();
  await new Promise((resolve) => server.close(resolve));
}
