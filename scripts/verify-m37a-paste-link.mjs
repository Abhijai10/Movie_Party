// Render the unchanged CreatePartyView entry point against its explicit
// test-only IPC harness. No real provider requests, external page opens,
// user profile, or physical devices; all cases use synthetic addresses.
import assert from "node:assert/strict";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { createServer } from "vite";
import { verifyLinkCurrentCycle } from "./verify-b1-link-current-cycle.mjs";
const { chromium } = await import(pathToFileURL(process.env.MP_PLAYWRIGHT_MODULE).href);
const server = await createServer({
  root: process.cwd(), configFile: false, envFile: false,
  cacheDir: path.join(process.env.TMPDIR, "vite-m37a-link"),
  logLevel: "error", server: { host: "127.0.0.1", port: 0, hmr: false, watch: null },
});
let browser;
try {
  await server.listen();
  const origin = "http://127.0.0.1:" + server.httpServer.address().port;
  browser = await chromium.launch({
    executablePath: process.env.MP_CHROMIUM, headless: true, chromiumSandbox: true,
    args: ["--disable-background-networking", "--disable-sync", "--use-mock-keychain"],
  });
  let checks = 0;
  for (const viewport of [{ width: 900, height: 600 }, { width: 1280, height: 800 }]) {
    const context = await browser.newContext({ viewport });
    const denied = [];
    await context.route("**/*", (r) => {
      if (r.request().url().startsWith(origin + "/")) return r.continue();
      denied.push("outbound");
      return r.abort();
    });
    const page = await context.newPage();
    let errors = 0;
    page.on("pageerror", () => { errors++; });
    for (const [url, text, chosen] of [
      ["https://media.example/movie.mp4?token=synthetic", "Native video candidate", "link"],
      ["https://media.example/extensionless", "Unrecognized address", "link"],
      ["https://www.youtube.com/watch?v=abcdefghijk", "Official YouTube", "youtube"],
      ["https://www.netflix.com/title/42", "No approved in-app player", "manualWebsite"],
      ["https://media.example/watch.html", "This is a webpage", "manualWebsite"],
      ["https://media.example/vod.m3u8", "Clear HLS candidate", "link"],
      ["http://media.example/vod.m3u8", "No DASH/live/protected stream", null],
      ["https://media.example/clear.mpd", "No DASH/live/protected stream", null],
      ["https://user:pass@media.example/movie.mp4", "without sign-in details", null],
      ["https://cinejoy.pk/", "not an approved source", null],
      ["https://sub.cinejoy.pk/synthetic.mp4?fixture=private", "not an approved source", null],
    ]) {
      await page.goto(origin + "/src/test-ui/create.html?direct");
      const input = page.getByTestId("link-url-input");
      await input.fill(url);
      const classification = page.getByTestId("paste-link-route");
      await page.waitForFunction(text=>new RegExp(text,"i").test(document.querySelector('[data-testid="paste-link-route"]')?.textContent??""),text);
      assert.match(await classification.textContent(), new RegExp(text, "i"));
      const wholeFile = page.getByText("Optional full-file check", { exact: true });
      const wantsWholeFile = url === "https://media.example/movie.mp4?token=synthetic" || url === "https://media.example/extensionless";
      assert.equal(await wholeFile.count(), wantsWholeFile ? 1 : 0, "only file/unknown candidates expose exact whole-file verification");
      const note = page.getByTestId("fixture-note");
      assert.equal(await note.textContent(), "", "paste never creates, opens or changes type");
      const primary = page.getByTestId("prepare-cinema-btn");
      const manual = page.getByRole("button", { name: "Website room (manual playback)" });
      if (chosen === null) {
        assert.equal(await primary.isDisabled(), true);
        assert.equal(await manual.count(), 0);
      } else {
        const button = chosen === "manualWebsite" ? manual : primary;
        await button.scrollIntoViewIfNeeded();
        assert.equal(await button.isEnabled(), true);
        const bounding = await button.boundingBox();
        assert.ok(bounding && bounding.y >= -1 && bounding.y + bounding.height <= viewport.height + 1,
          "confirmation cannot be hidden below the compact window");
        if (chosen === "youtube") assert.match(await button.textContent(), /Check YouTube/);
        if (viewport.width === 900) {
          if (chosen === "manualWebsite") await button.press("Enter");
          else await input.press("Enter");
        } else await button.click();
        await page.waitForFunction((expected) => document.querySelector('[data-testid="fixture-note"]')?.textContent === expected, "create:" + chosen);
        assert.equal(await note.getAttribute("data-count"), "1");
      }
      checks++;
    }
    // Deliberately delay the old native response after the next input was
    // rejected. Neither keyboard nor click may re-enable its retired action.
    await page.goto(origin + "/src/test-ui/create.html?direct&w1-race");
    const input = page.getByTestId("link-url-input"), note = page.getByTestId("fixture-note");
    const primary = page.getByTestId("prepare-cinema-btn");
    await input.fill("https://media.example/movie.mp4?token=synthetic");
    await page.waitForFunction(()=>document.body.dataset.w1Delayed === "started");
    assert.equal(await primary.isDisabled(),true);
    await input.fill("https://cinejoy.pk/");
    await page.waitForFunction(()=>document.querySelector('[data-testid="paste-link-route"]')?.textContent?.includes("not an approved source"));
    await page.waitForFunction(()=>document.body.dataset.w1Delayed === "finished");
    assert.equal(await primary.isDisabled(), true);
    assert.equal(await page.getByRole("button",{name:"Website room (manual playback)"}).count(), 0);
    await input.press("Enter");
    assert.equal(await note.getAttribute("data-count"), "0");
    await input.fill("https://media.example/movie.mp4?token=synthetic");
    await page.waitForFunction(()=>!document.querySelector('[data-testid="prepare-cinema-btn"]').disabled);
    await primary.click();
    assert.equal(await note.getAttribute("data-count"), "1");
    checks++;
    assert.equal(denied.length, 0, "pasting did not issue a provider or video request");
    assert.equal(errors, 0, "no browser exceptions");
    await context.close();
  }
  console.log("M37A_LINK_UI", checks, "rendered explicit route/disabled/no-side-effect journeys passed at compact and desktop sizes");
  await verifyLinkCurrentCycle(browser, origin);
} finally {
  await browser?.close();
  await server.close();
}
