// Actual React lifecycle regression, run inside the owned Paste Link fixture
// server/browser. Every native response is explicitly synthetic and deferred.
import assert from "node:assert/strict";

export async function verifyLinkCurrentCycle(browser, origin) {
  const context = await browser.newContext();
  const denied = [], errors = [];
  let checks = 0;
  await context.route("**/*", route => {
    if (route.request().url().startsWith(origin + "/")) return route.continue();
    denied.push("outbound");
    return route.abort();
  });
  const A = { raw: "synthetic-A", intent: "hostPaste", enabled: true, context: "local-ctx", nativeContext: "local-native", scope: { sessionGeneration: 3, mediaId: "local-media" } };
  async function requestCount(page, n) { await page.waitForFunction(n => window.linkCurrentCycleFixture.count() === n, n); }
  async function render(page, props = A, strict = false) { return page.evaluate(({ props, strict }) => window.linkCurrentCycleFixture.render(props, strict), { props, strict }); }
  async function settle(page, index, kind) { await page.evaluate(({ index, kind }) => window.linkCurrentCycleFixture.settle(index, kind), { index, kind }); }
  async function state(page) { return page.evaluate(() => window.linkCurrentCycleFixture.snapshot()); }
  async function awaitState(page, wanted) { await page.waitForFunction(wanted => window.linkCurrentCycleFixture.snapshot()?.state === wanted, wanted); return state(page); }
  function expectPending(s) { assert.deepEqual(s, { state: "pending", action: "", hint: "Checking link…" }); }
  function expectAllowed(s, reason) { assert.deepEqual(s, { state: reason, action: "checkDirect", hint: "Synthetic " + reason }); }
  function expectRefused(s, reason) { assert.deepEqual(s, { state: reason, action: "", hint: "Synthetic " + reason }); }
  async function tick(page) { await page.evaluate(() => new Promise(resolve => window.requestAnimationFrame(() => window.requestAnimationFrame(resolve)))); }
  async function withPage(name, body) {
    const page = await context.newPage();
    page.on("pageerror", () => { errors.push("synthetic browser exception"); });
    try {
      await page.goto(origin + "/src/test-ui/link-current-cycle.html");
      await page.waitForFunction(() => !!window.linkCurrentCycleFixture);
      await body(page);
      checks++;
      console.log("B1_LINK_CURRENT_CYCLE", name, "PASS");
    } finally { await page.close(); }
  }
  try {
    await withPage("initial and stable rerender", async page => {
      expectPending(await render(page)); await requestCount(page, 1);
      assert.deepEqual(await page.evaluate(() => window.linkCurrentCycleFixture.args(0)), { url: A.raw, intent: A.intent, context: A.nativeContext, scope: A.scope });
      await settle(page, 0, "allow-A"); expectAllowed(await awaitState(page, "allow-A"), "allow-A");
      expectAllowed(await render(page), "allow-A"); await tick(page); await requestCount(page, 1);
    });
    await withPage("disable and reenable same key requires fresh", async page => {
      expectPending(await render(page)); await requestCount(page, 1); await settle(page, 0, "allow-A-old"); await awaitState(page, "allow-A-old");
      expectPending(await render(page, { ...A, enabled: false })); expectPending(await render(page)); await requestCount(page, 2);
      await settle(page, 1, "deny-A-fresh"); expectRefused(await awaitState(page, "deny-A-fresh"), "deny-A-fresh");
    });
    await withPage("A B A retires promise and old result", async page => {
      expectPending(await render(page)); await requestCount(page, 1); await settle(page, 0, "allow-A-old"); await awaitState(page, "allow-A-old");
      expectPending(await render(page, { ...A, raw: "synthetic-B" })); await requestCount(page, 2);
      expectPending(await render(page)); await requestCount(page, 3); await settle(page, 1, "allow-B-retired"); await tick(page); expectPending(await state(page));
      await settle(page, 2, "deny-A-fresh"); expectRefused(await awaitState(page, "deny-A-fresh"), "deny-A-fresh");
    });
    await withPage("old failure restart is pending", async page => {
      expectPending(await render(page)); await requestCount(page, 1); await settle(page, 0, "failure");
      assert.deepEqual(await awaitState(page, "unavailable"), { state: "unavailable", action: "", hint: "Link check unavailable. Edit the link to retry." });
      expectPending(await render(page, { ...A, enabled: false })); expectPending(await render(page)); await requestCount(page, 2);
      await settle(page, 1, "allow-fresh"); expectAllowed(await awaitState(page, "allow-fresh"), "allow-fresh");
    });
    await withPage("all key fields change and exact native args", async page => {
      let props = A; expectPending(await render(page, props)); await requestCount(page, 1); await settle(page, 0, "allow-0"); await awaitState(page, "allow-0");
      const changes = [{ intent: "directRoom" }, { context: "local-ctx-2" }, { nativeContext: "local-native-2" }, { scope: { sessionGeneration: 4, mediaId: "local-media" } }, { scope: { sessionGeneration: 4, mediaId: "local-media-2" } }, { raw: " synthetic-C " }];
      for (let i = 0; i < changes.length; i++) {
        props = { ...props, ...changes[i] }; expectPending(await render(page, props)); await requestCount(page, i + 2);
        assert.deepEqual(await page.evaluate(i => window.linkCurrentCycleFixture.args(i), i + 1), { url: props.raw.trim(), intent: props.intent, context: props.nativeContext, scope: props.scope });
        await settle(page, i + 1, "allow-" + (i + 1)); expectAllowed(await awaitState(page, "allow-" + (i + 1)), "allow-" + (i + 1));
      }
    });
    await withPage("StrictMode effect restart and unmount", async page => {
      expectPending(await render(page, A, true)); await requestCount(page, 2);
      await settle(page, 0, "allow-retired-strict"); await tick(page); expectPending(await state(page));
      await settle(page, 1, "allow-strict-current"); expectAllowed(await awaitState(page, "allow-strict-current"), "allow-strict-current");
      expectPending(await render(page, { ...A, raw: "synthetic-new" }, true)); await requestCount(page, 3);
      assert.equal(await page.evaluate(() => window.linkCurrentCycleFixture.unmount()), null); await settle(page, 2, "allow-retired-unmount"); await tick(page); assert.equal(await state(page), null);
    });
    await withPage("disabled empty never invokes", async page => {
      expectPending(await render(page, { ...A, raw: "", enabled: false })); await tick(page); await requestCount(page, 0);
      expectPending(await render(page, { ...A, enabled: false })); await tick(page); await requestCount(page, 0);
    });
    await withPage("malformed native response refused", async page => {
      expectPending(await render(page)); await requestCount(page, 1); await settle(page, 0, "malformed");
      assert.deepEqual(await awaitState(page, "unavailable"), { state: "unavailable", action: "", hint: "Link check unavailable. Edit the link to retry." });
    });
    assert.equal(checks, 8); assert.deepEqual(denied, []); assert.deepEqual(errors, []);
    console.log("B1_LINK_CURRENT_CYCLE_PASS", checks, "owned React journeys; zero external requests and browser errors");
  } finally { await context.close(); }
}
