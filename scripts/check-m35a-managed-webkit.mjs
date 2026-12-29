// M35A owner-safe synthetic UI. Not installed Safari or the existing Chromium/CDP ten-scenario gate.
import assert from "node:assert/strict";
import { constants, accessSync } from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { tmpdir } from "node:os";
import { resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
import { createServer } from "vite";

const t7 = "/Volumes/T7 Shield/";
const managed = process.env.PLAYWRIGHT_BROWSERS_PATH;
const fixtureModule = process.env.MP_PLAYWRIGHT_MODULE;
assert(managed?.startsWith(t7) && fixtureModule?.startsWith(t7) &&
  tmpdir().startsWith(t7) && process.cwd().startsWith(t7),
  "Use an existing managed WebKit and owned fixture/temp paths on T7. No system browser.");
const { webkit } = await import(pathToFileURL(fixtureModule).href);
assert(webkit.executablePath().startsWith(resolve(managed) + sep));
accessSync(webkit.executablePath(), constants.X_OK);

const owned = (view) => "m31b.html?view=" + view;
const scenes = [
  ["Home", "home.html", "[data-testid=home-screen]"],
  ["First run", owned("first"), "[data-testid=first-run]"],
  ["Tailscale", owned("tailscale") + "&error=1", "[data-testid=tailscale-setup]"],
  ["Friends", "friends.html", "[data-testid=friends-screen]"],
  ["Watchlist", "watchlist.html", ".wl-screen"],
  ["Discover", "discover.html", ".ds-screen"],
  ["Schedule", owned("schedule"), "[data-testid=schedule-screen]"],
  ["Create local", "create.html?long=1", "[data-testid=upload-pick-btn]"],
  ["Provider content", "provider-content.html?theme-fixture=1", ".provider-chooser"],
  ["Create direct", "create.html?direct=1", ".create-shell"],
  ["Join", "join.html", "[data-testid=join-code-input]"],
  ["Lobby", owned("lobby"), ".lobby-screen"],
  ["Readiness", owned("ready"), "[data-testid=ready-back-btn]"],
  ["Cinema reconnect", owned("cinema"), ".reconnect-overlay"],
  ["Settings", owned("settings"), "[data-testid=settings-general]"],
  ["End confirmation", owned("end"), "[role=dialog]"],
  ["Invite", owned("invite"), "[role=dialog]"],
  ["Error", owned("error"), "[data-testid=error-screen]"],
  ["Loading", owned("loading"), "[aria-labelledby=loading-title]"],
];
let vite, browser, transport;
try {
  vite = await createServer({
    configFile: false, envFile: false,
    server: { middlewareMode: true, hmr: false, watch: null }, clearScreen: false,
  });
  transport = createHttpServer((req, res) => vite.middlewares(req, res, () => {
    res.writeHead(404);
    res.end("Owned fixture paths only");
  }));
  await new Promise((done, fail) => {
    transport.once("error", fail);
    transport.listen(0, "127.0.0.1", done);
  });
  const addr = transport.address();
  assert(addr && typeof addr !== "string");
  const origin = "http://127.0.0.1:" + addr.port;
  browser = await webkit.launch({ headless: true, timeout: 15_000 });
  const context = await browser.newContext({ reducedMotion: "reduce", serviceWorkers: "block" });
  context.setDefaultTimeout(6_000);
  await context.route("**/*", async (route) => {
    if (new URL(route.request().url()).origin !== origin) await route.abort();
    else await route.continue();
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const navigate = async (url, selector) => {
    const response = await page.goto(origin + url, { waitUntil: "load", timeout: 12_000 });
    assert(response?.ok(), url);
    await page.locator(selector).first().waitFor({ state: "visible" });
    await page.evaluate(() => document.fonts.ready.then(() => undefined));
  };
  const waitText = async (selector, query) => {
    await page.waitForFunction(([path, text]) => document.querySelector(path)?.textContent.includes(text),
      [selector, query], { timeout: 6_000 });
  };
  const expectTheme = async (which) => assert.equal(
    await page.evaluate(() => document.documentElement.dataset.theme), which);

  const checkStaleRead = async () => {
    await navigate("/tests/ui/companion.html?phase=stale", ".companion-settings");
    await waitText(".companion-settings [role=status]", "Connected to the selected tab");
    await page.waitForFunction(() => document.body.dataset.statusReadStarted === "true");
    await page.getByRole("button", { name: "Unlink browser", exact: true }).click();
    await waitText(".companion-settings [role=status]", "Waiting for the extension to pair.");
    await page.getByRole("button", { name: "Release earlier status read", exact: true }).click();
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    assert(await page.locator(".companion-settings [role=status]").evaluate((el) =>
      el.textContent.includes("Waiting for the extension to pair.")), "An old status read replaced successful unlink.");
    console.log("PASS an old companion status read cannot replace unlink");
  };

  if (process.argv.includes("--companion-race")) {
    await checkStaleRead();
    assert.deepEqual(errors, []);
    await context.close();
  } else {
    let cases = 0;
    for (const [width, height] of [[900, 600], [1440, 900]]) {
      await page.setViewportSize({ width, height });
      for (const theme of ["dark", "light"]) {
        for (const [label, url, selector] of scenes) {
          await navigate("/src/test-ui/" + url, selector);
          const result = await page.evaluate(({ theme, selector }) => {
            // Old fixture hosts do not run the theme bootstrap. Apply the same
            // root attribute and keep the independent actual toggle check below.
            document.documentElement.dataset.theme = theme;
            const root = document.querySelector("#root");
            const rect = document.querySelector(selector).getBoundingClientRect();
            return { background: getComputedStyle(root).backgroundColor,
              x: rect.x, right: rect.right, width: rect.width, client: root.clientWidth, scroll: root.scrollWidth,
              motion: matchMedia("(prefers-reduced-motion: reduce)").matches };
          }, { theme, selector });
          const name = [label, theme, width + "x" + height].join(" | ");
          assert.equal(result.background, theme === "dark" ? "rgb(5, 5, 11)" : "rgb(250, 248, 244)", name);
          assert(result.width > 0 && result.x >= -2 && result.right <= width + 2 &&
            result.scroll <= result.client + 2 && result.motion, name + " invalid geometry or motion: " + JSON.stringify(result));
          if (label === "Tailscale") {
            for (const text of ["Open Tailscale", "Check again"]) {
              const box = await page.getByRole("button", { name: text, exact: true }).boundingBox();
              assert(box && box.height >= 44 && box.y >= 0 && box.y + box.height <= height,
                name + " inaccessible action: " + text);
            }
          }
          if (label === "Discover") {
            assert(result.width >= width - 1, name + " Discover background is not full width.");
          }
          if (label === "Cinema reconnect") {
            assert.equal(await page.locator(".movie-frame").evaluate((e) => getComputedStyle(e).backgroundColor),
              "rgb(0, 0, 0)", name + " video tint");
          }
          cases++;
          console.log("PASS themed fixture", name);
        }
      }
    }

    await page.setViewportSize({ width: 900, height: 600 });
    await navigate("/src/test-ui/home.html", "[data-testid=home-theme-toggle]");
    await page.evaluate(() => {
      localStorage.setItem("movie-party.theme", "dark");
    });
    await navigate("/src/test-ui/m31b.html?view=settings", "[data-testid=settings-general]");
    await expectTheme("dark");
    await page.getByRole("button", { name: "Light", exact: true }).click();
    await expectTheme("light");
    await page.reload();
    await expectTheme("light");
    for (const [label, key] of [["Playback", "playback"], ["Network", "network"], ["Call", "call"], ["Storage", "storage"], ["Connected Services", "providers"], ["Browser setup", "browser"], ["Phone remote", "phone"], ["Privacy", "privacy"], ["Diagnostics", "diagnostics"]]) {
      await page.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: label, exact: true }).click();
      await page.getByTestId("settings-section-title-" + key).waitFor();
    }
    console.log("PASS settings theme persisted and 9 real sections accessible");

    await navigate("/src/test-ui/m31b.html?view=settings&playback-reply=null", "[data-testid=settings-general]");
    const settingsNav = page.getByRole("navigation", { name: "Settings sections" });
    await settingsNav.getByRole("button", { name: "Playback", exact: true }).click();
    await page.getByTestId("settings-section-title-playback").waitFor();
    await page.getByRole("alert").filter({ hasText: "Could not read playback state." }).waitFor();
    await settingsNav.getByRole("button", { name: "Network", exact: true }).click();
    await page.getByTestId("settings-section-title-network").waitFor();
    console.log("PASS missing playback IPC reply preserves Settings and reports unavailability");

    await navigate("/src/test-ui/create.html?long=1", "[data-testid=upload-pick-btn]");
    assert(await page.getByTestId("prepare-cinema-btn").isDisabled());
    await page.getByTestId("upload-pick-btn").click();
    await page.waitForFunction(() => document.querySelector(".create-file-name")?.title.endsWith("final.mkv"));
    await page.getByTestId("prepare-cinema-btn").click();
    await page.getByTestId("create-room-btn").waitFor();
    assert.equal(await page.locator(".create-file-name:visible").count(), 1);
    assert.equal(await page.getByTestId("upload-change-btn").isVisible(), false);
    await page.getByRole("button", { name: "Change", exact: true }).click();
    await page.getByTestId("upload-change-btn").waitFor();
    assert.equal(await page.locator(".create-file-name:visible").count(), 1);
    await page.getByTestId("prepare-cinema-btn").click();
    await page.getByTestId("create-room-btn").click();
    await waitText("[data-testid=fixture-note]", "create:local");
    console.log("PASS file-select gate, long accessible filename and one confirmation control");

    await navigate("/tests/ui/companion.html?phase=connected", ".companion-settings");
    await waitText(".companion-settings [role=status]", "Connected to the selected tab");
    await waitText(".companion-settings", "not proof of sign-in or playback");
    const choice = page.getByRole("combobox", { name: "Preferred browser for compatible optional playback" });
    await choice.selectOption("chrome");
    const reminder = page.getByRole("textbox", { name: "Connection label (optional)" });
    await reminder.fill("Disposable test label");
    await page.getByRole("button", { name: "Save connection label", exact: true }).click();
    assert.equal(await reminder.getAttribute("placeholder"), "Disposable test label");
    await choice.selectOption("safari");
    await waitText(".companion-settings", "signed build, pairing and real playback have not been verified");
    assert.equal(await page.locator(".companion-install").count(), 0);

    await navigate("/tests/ui/companion.html?phase=disconnected", ".companion-settings");
    await waitText(".companion-settings [role=status]", "stopped responding");
    await waitText(".companion-settings", "Paired browser: Safari");
    assert(!await page.locator(".companion-settings").evaluate((el) =>
      el.textContent.includes("Browser connected to Movie Party")));
    await navigate("/tests/ui/companion.html?phase=unavailable", ".companion-settings");
    await waitText(".companion-settings [role=status]", "Could not check the local companion.");
    assert(await page.getByRole("button", { name: "Start pairing", exact: true }).isDisabled());
    await checkStaleRead();
    console.log("PASS preferred-browser label, honest paired/connected/disconnected/failed-read and Safari guidance fixtures");

    await navigate("/src/test-ui/"+owned("settings"), ".settings-layout");
    await page.getByRole("button", {name:"Browser setup",exact:true}).click();
    const siteSettings = page.getByRole("region", {name:"Requested websites"});
    await siteSettings.getByLabel("HTTPS homepage").fill("https://classroom.example.org");
    await siteSettings.getByRole("button", {name:"Save site",exact:true}).click();
    await waitText("[aria-label='Requested websites']", "Unverified origin");
    await waitText("[aria-label='Requested websites']", "A saved homepage grants no access");
    await siteSettings.getByRole("button", { name:"Remove https://classroom.example.org",exact:true }).click();
    await waitText("[aria-label='Requested websites']", "Removed.");
    assert.equal(await siteSettings.getByRole("button", { name:"Remove https://classroom.example.org",exact:true }).count(),0);
    console.log("PASS requested site static status/add/remove fixture without browsing");

    await navigate("/src/test-ui/provider-content.html?discovery=1", "#stream-search");
    await page.locator("#stream-search").fill("Fixture outage");
    await waitText(".streaming-setup", "TMDB is busy");
    await page.locator("#stream-search").fill("Fixture Cinema");
    await waitText("[aria-label='Matching titles']", "TV show · 2024");
    await page.getByRole("button", { name: /TV show · 2024/ }).click();
    await page.locator("#stream-region").selectOption("GB");
    await waitText("[aria-label='Where to watch']", "Amazon Video UK");
    assert(!await page.locator("[aria-label='Where to watch']").evaluate((el) => el.textContent.includes("YouTube")));
    await page.locator("#stream-region").selectOption("IN");
    await page.getByRole("button", { name: /Amazon Prime Video/ }).click();
    await waitText("[aria-label='External streaming']", "watch in your browser, not in Cinema");
    assert.equal(await page.locator("body").getAttribute("data-explicit-provider"), null);
    await page.getByRole("button", { name: "Open service home page", exact: true }).click();
    await page.waitForFunction(() => document.body.dataset.explicitProvider === "prime" &&
      document.body.dataset.officialDiscovery === "true");
    assert.equal(await page.locator("body").getAttribute("data-manual-return"), null);
    await waitText("[data-testid='manual-connection-status']", "can’t verify sign-in or title access");
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await page.waitForFunction(() => Number(document.body.dataset.manualStatus ?? "0") > 0);
    assert.equal(await page.locator("body").getAttribute("data-manual-return"), null);
    await page.getByRole("button", { name: "Cancel website step", exact: true }).click();
    await waitText("[data-testid='manual-connection-status']", "Website step cancelled");
    await page.waitForFunction(() => document.body.dataset.manualCancelled === "1");
    assert.equal(await page.locator("body").getAttribute("data-manual-return"), null);
    await page.getByRole("button", { name: "Open service home page", exact: true }).click();
    await page.getByRole("button", { name: "Continue to manual room", exact: true }).waitFor();
    await page.getByLabel("Official title link").fill("https://www.primevideo.com/detail/0FOO");
    await page.waitForFunction(() => document.body.dataset.manualCancelled === "2");
    assert.equal(await page.locator("body").getAttribute("data-manual-return"), null);
    await page.getByRole("button", { name: "Open service home page", exact: true }).click();
    await page.getByRole("button", { name: "Continue to manual room", exact: true }).click();
    await page.waitForFunction(() => document.body.dataset.manualReturn === "confirmed");
    await waitText("aside", "Creating manualWebsite");
    await page.getByRole("button", { name: "Finish creation", exact: true }).click();
    await waitText("aside", "Created manualWebsite");
    await page.getByRole("button", { name: /^YouTube/ }).first().click();
    const publicVideo = page.locator("[aria-label='Public YouTube video']");
    assert.equal(await publicVideo.locator("input").count(),0);
    await publicVideo.getByRole("button", { name: "Paste a YouTube link", exact: true }).press("Enter");
    const paste=page.getByTestId("link-url-input");
    await paste.waitFor();
    const checkInRoom=page.getByTestId("prepare-cinema-btn");
    assert(await checkInRoom.isDisabled());
    await paste.fill("https://www.youtube.com/watch?v=abcdefghijk");
    await checkInRoom.click();
    await waitText("aside", "Creating youtube");
    await page.getByRole("button", { name: "Finish creation", exact: true }).click();
    await waitText("aside", "Created youtube");
    assert.equal(await page.locator("body").getAttribute("data-legacy-provider-called"), null);
    console.log("PASS public synthetic catalogue and explicit browser-only provider workflow; no real site opened");

    await navigate("/src/test-ui/" + owned("manual-lobby"), ".lobby-screen");
    await waitText("[aria-label='Manual countdown cue']", "Local cue only");
    assert.equal(await page.getByText("Strict sync", { exact: true }).count(), 0);
    assert.equal(await page.getByText(/\ds prepared/).count(), 0);
    await page.getByRole("button", { name: "Compact companion", exact: true }).click();
    assert((await page.locator(".lobby-screen").getAttribute("class")).includes("manual-companion-compact"));
    await page.getByRole("button", { name: "Start 3-second cue", exact: true }).click();
    await page.getByRole("button", { name: "Cancel countdown", exact: true }).click();
    await waitText("[aria-label='Manual countdown cue']", "No active cue");
    assert.equal(await page.getByTestId("lobby-continue-btn").count(), 0);
    await page.getByRole("button", { name: "Full room", exact: true }).click();
    assert(!(await page.locator(".lobby-screen").getAttribute("class")).includes("manual-companion-compact"));
    await page.getByRole("button", { name: "Float companion", exact: true }).click();
    await page.getByRole("button", { name: "Dock window", exact: true }).waitFor();
    assert((await page.locator(".lobby-screen").getAttribute("class")).includes("manual-companion-compact"));
    assert(await page.getByRole("button", { name: "Full room", exact: true }).isDisabled());
    await page.getByRole("button", { name: "Dock window", exact: true }).click();
    await page.getByRole("button", { name: "Float companion", exact: true }).waitFor();
    assert(!(await page.locator(".lobby-screen").getAttribute("class")).includes("manual-companion-compact"));
    await navigate("/src/test-ui/" + owned("manual-lobby") + "&private=1", ".lobby-screen");
    assert.equal(await page.getByRole("region", { name: "Manual countdown cue" }).count(), 0);
    assert.equal(await page.getByRole("button", { name: "Float companion", exact: true }).count(), 0);
    assert.equal(await page.getByRole("button", { name: "Toggle lobby chat" }).count(), 0);
    console.log("PASS manual external companion truth, local cue, compact layout and privacy fixtures");

    await navigate("/src/test-ui/" + owned("call-modes"), "[data-testid=room-ghost-mode]");
    await page.getByTestId("room-ghost-mode").click();
    await page.waitForFunction(() => document.querySelector("[data-testid=room-ghost-mode]")?.getAttribute("aria-pressed") === "true");
    assert.equal(await page.getByTestId("cinema-chat-btn").count(), 0);
    assert.equal(await page.getByTestId("cinema-play-btn").count(), 1);
    await page.getByTestId("room-privacy-mode").click();
    await waitText("[data-testid=m31b-fixture-note]", "capture-stopped");
    await page.getByTestId("room-privacy-mode").click();
    await page.getByTestId("room-ghost-mode").click();
    await page.waitForFunction(() => document.querySelector("[data-testid=cinema-mic-btn]")?.getAttribute("aria-label") === "Unmute microphone");
    console.log("PASS visible Ghost and Privacy do not remove playback or restart capture");

    await page.setViewportSize({ width: 390, height: 844 });
    await navigate("/src/test-ui/mobile-remote.html", "#toggle");
    await waitText("#connection", "Live");
    await page.locator("#theme-toggle").click();
    await expectTheme("light");
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    const toggle = await page.locator("#toggle").boundingBox();
    assert(toggle && toggle.height >= 44);
    await page.locator("#toggle").click();
    await waitText("#command-notice", "Pause request accepted.");
    console.log("PASS 390 px bundled phone UI/pause receipt in isolated API fixture");
    assert.deepEqual(errors, []);
    await context.close();
    console.log("M35A managed WebKit", browser.version(), cases, "themed fixture cases and 6 focused journeys passed; not installed Safari");
  }
} finally {
  await browser?.close();
  transport?.closeAllConnections();
  transport?.close();
  await vite?.close();
}
