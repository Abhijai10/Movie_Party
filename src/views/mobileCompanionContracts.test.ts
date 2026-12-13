import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/**
 * The phone remote's page is plain JavaScript served by the Rust binary, so it
 * has no DOM test harness. These assertions read the shipped source and pin the
 * wiring that keeps the phone safe: the token goes in a header (never a URL),
 * every command names an action, the page has no inline script, and the desktop
 * settings section is mounted where the person looks for it.
 */

const page = readFileSync("src-tauri/mobile-web/index.html", "utf8");
const script = readFileSync("src-tauri/mobile-web/app.js", "utf8");
const settings = readFileSync("src/views/MobileCompanionSettings.tsx", "utf8");
const backend = readFileSync("src/backend/appRuntime.ts", "utf8");

describe("phone remote page", () => {
  it("loads its script and stylesheet by relative path and has no inline script", () => {
    expect(page).toContain('<link rel="stylesheet" href="styles.css" />');
    expect(page).toContain('<script src="app.js"></script>');
    expect(page).not.toMatch(/<script(?![^>]*src)[^>]*>/);
    expect(page).not.toMatch(/\son[a-z]+\s*=/i);
    expect(page).toContain('name="viewport"');
    expect(page).toContain('lang="en"');
  });

  it("ships one self-consistent asset set with no development cache-buster", () => {
    // The dev fixture appends ?fixture=<stamp> when it re-reads index.html; that
    // query must never reach the production page the Rust binary embeds.
    expect(page).not.toMatch(/(?:styles\.css|app\.js)\?/);
    expect(page).not.toContain("?fixture=");

    // Every element the page script looks up must exist in the shipped markup,
    // so an edited id cannot silently disable a control.
    const ids = new Set([...page.matchAll(/id="([^"]+)"/g)].map((match) => match[1]));
    const referenced = new Set(
      [...script.matchAll(/(?:el|text|setHidden)\("([^"]+)"\)/g)].map((match) => match[1]),
    );
    expect(referenced.size).toBeGreaterThan(20);
    expect([...referenced].filter((id) => !ids.has(id))).toEqual([]);
  });

  it("sends the token as a bearer header and never in a URL", () => {
    expect(script).toContain('"Bearer " + state.token');
    expect(script).not.toMatch(/token=/);
    expect(script).toContain('credentials: "omit"');
  });

  it("posts every transport change to the command endpoint and renders what returns", () => {
    expect(script).toContain('"/api/command"');
    for (const action of [
      "play",
      "pause",
      "seek",
      "chat",
      "react",
      "watchlist.watched",
      "schedule.cancel",
      "schedule.respond",
    ]) {
      expect(script).toContain(`"${action}"`);
    }
    expect(script).toContain("renderRoom(result.payload.state)");
  });

  it("never asks the desktop for the invitation credential or a schedule media id", () => {
    expect(script).not.toContain("inviteCode");
    expect(script).not.toContain("schedule.mediaId");
  });

  it("treats the desktop as the authority: it polls and renders, never decides", () => {
    expect(script).toContain('"/api/state"');
    expect(script).toContain("POLL_MS = 2500");
    expect(script).not.toContain("localhost:");
    expect(script).not.toContain("http://100.");
  });

  it("unpairs locally and says the desktop must also remove the phone", () => {
    expect(script).toContain("forgetCredential");
    expect(script).toContain("Remove it on the desktop too");
  });

  it("shows a visible offline state instead of a stale room", () => {
    expect(script).toContain("showOffline");
    expect(page).toContain("The desktop went quiet.");
  });

  it("reads the fixture's page and script past the dev server's stale src-tauri cache", () => {
    // The dev server does not watch src-tauri/, so it can keep serving a copy of
    // these files from before the page was edited. Reading them without a unique
    // query string rendered a page whose transport buttons had no data-action.
    const fixture = readFileSync("src/test-ui/mobile-remote.fixture.ts", "utf8");
    expect(fixture).toContain("const stamp = String(Date.now());");
    expect(fixture).toContain('"/src-tauri/mobile-web/index.html?fixture=" + stamp');
    expect(fixture).toContain('"/src-tauri/mobile-web/app.js?fixture=" + stamp');
  });
});

describe("Settings › Mobile companion", () => {
  it("is mounted next to the existing-browser companion in Settings", () => {
    const settingsView = readFileSync("src/views/SettingsView.tsx", "utf8");
    expect(settingsView).toContain("<MobileCompanionSettings />");
    expect(settingsView).toContain("<CompanionSettings />");
    expect(settingsView.indexOf("<CompanionSettings />")).toBeLessThan(
      settingsView.indexOf("<MobileCompanionSettings />"),
    );
  });

  it("talks only to the mobile commands the backend exposes", () => {
    for (const command of [
      "mobile_status",
      "mobile_start",
      "mobile_stop",
      "mobile_new_code",
      "mobile_revoke_device",
      "mobile_set_device_capabilities",
      "mobile_pairing_qr",
    ]) {
      expect(backend).toContain(`"${command}"`);
    }
  });

  it("revokes and narrows, and injects markup only for the desktop's own QR", () => {
    expect(settings).toContain("revokeMobileDevice(device.deviceId)");
    expect(settings).toContain("setMobileDeviceCapabilities(device.deviceId, next)");
    const uses = settings.split("dangerouslySetInnerHTML").length - 1;
    expect(uses).toBe(1);
    expect(settings).toContain("mobilePairingQr()");
  });

  it("keeps viewRoom on every device so a narrowed phone still shows the room", () => {
    expect(settings).toContain('next.includes("viewRoom")');
  });
});
