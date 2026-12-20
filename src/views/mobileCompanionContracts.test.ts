import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { loadRemotePage, type RemotePage } from "../test-ui/mobileRemoteHarness";

/**
 * The phone remote's page is plain JavaScript served by the Rust binary. The
 * assertions at the top of this file read the shipped source and pin the wiring
 * that keeps the phone safe: the token goes in a header (never a URL), every
 * command names an action, the page has no inline script, and the desktop
 * settings section is mounted where the person looks for it.
 *
 * The runtime block at the bottom executes the same shipped app.js against a
 * synthetic DOM, fake fetch and manual timers, so ordering between overlapping
 * polls and commands is exercised as behaviour rather than read as source.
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
    expect(page).toContain("Laptop offline");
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

describe("Settings › Phone remote", () => {
  it("mounts the remote in its own section and has a Home entry into that section", () => {
    const view = readFileSync("src/views/SettingsView.tsx", "utf8");
    const shell = readFileSync("src/components/AppShell.tsx", "utf8");
    const phone = view.slice(view.indexOf('section === "phone"'), view.indexOf('section === "privacy"'));
    expect(phone).toContain("<MobileCompanionSettings />");
    expect(phone).not.toContain("CompanionSettings preferences");
    expect(shell).toMatch(/onOpenPhone=\{\(\) => \{ goSettings\(true\); \}\}/);
    expect(shell).toContain("showPhone={openPhoneSettings}");
    expect(settings).toContain("navigator.clipboard.writeText(status.url");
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

interface RoomView {
  serverTimeMs: number;
  screen: string;
  room: { state: string; role: string; hostOnlyControls: boolean };
  playback: {
    state: string;
    positionMs: number;
    durationMs: number;
    bufferedAheadMs: number;
    error: string | null;
  };
  participants: Array<{ name: string; role: string; connected: boolean; ready: boolean }>;
  chat: Array<{ id: string; sender: string; body: string }>;
  reactions: Array<{ id: string; sender: string; reaction: string }>;
  allowedReactions: string[];
  watchlist: Array<{ entryId: string; title: string; year: number; sourceKind: string; addedBy: string }>;
  schedules: Array<{ scheduleId: string; title: string; startsAtMs: number }>;
  pendingSchedule: null;
  device: { capabilities: string[] };
}

const GUEST_CAPABILITIES = ["viewRoom", "controlPlayback", "sendChat", "react", "watchlist", "schedule"];

function roomView(options: {
  at: number;
  positionMs?: number;
  state?: string;
  role?: string;
  capabilities?: string[];
}): RoomView {
  const playbackState = options.state ?? "playing";
  return {
    serverTimeMs: options.at,
    screen: "cinema",
    room: { state: playbackState, role: options.role ?? "host", hostOnlyControls: true },
    playback: {
      state: playbackState,
      positionMs: options.positionMs ?? 0,
      durationMs: 600_000,
      bufferedAheadMs: 0,
      error: null,
    },
    participants: [],
    chat: [],
    reactions: [],
    allowedReactions: ["😂"],
    watchlist: [],
    schedules: [],
    pendingSchedule: null,
    device: { capabilities: options.capabilities ?? GUEST_CAPABILITIES },
  };
}

function pairedPhone(): RemotePage {
  const phone = loadRemotePage({ html: page, script });
  phone.seedCredential({ token: "tok-A", deviceId: "dev-A", deviceName: "Phone A" });
  return phone;
}

describe("phone remote runtime (shipped app.js, synthetic DOM)", () => {
  it("persists the light choice without changing or sending a phone credential", () => {
    const phone = pairedPhone();
    phone.boot();
    const toggle = phone.element("theme-toggle");
    expect(phone.document.documentElement.getAttribute("data-theme")).toBe("dark");
    toggle.dispatch("click");
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    expect(phone.document.documentElement.getAttribute("data-theme")).toBe("light");
    expect(phone.window.localStorage.getItem("movieparty.remote.theme")).toBe("light");
    expect(phone.calls).toHaveLength(1);
    expect(phone.call(0).path).toBe("/api/state");
    const fresh = loadRemotePage({ html: page, script });
    fresh.window.localStorage.setItem("movieparty.remote.theme", phone.window.localStorage.getItem("movieparty.remote.theme") ?? "");
    fresh.boot();
    expect(fresh.document.documentElement.getAttribute("data-theme")).toBe("light");
    expect(fresh.calls).toHaveLength(0);
  });

  it("Host-only playback is unavailable on a guest phone even with a playback grant", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000, role: "guest" }) });
    await phone.flush();
    expect(phone.element("toggle").disabled).toBe(true);
    expect(phone.element("readonly-note").textContent).toContain("Only the host");
    phone.element("toggle").dispatch("click");
    await phone.flush();
    expect(phone.calls).toHaveLength(1);
  });

  it("blocks repeated transport taps, still queues distinct chat, and displays confirmed outcomes", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000 }) });
    await phone.flush();
    phone.element("toggle").dispatch("click");
    phone.element("toggle").dispatch("click");
    phone.element("seek-forward").dispatch("click");
    expect(phone.element("toggle").disabled).toBe(true);
    phone.element("chat-text").value = "hello";
    phone.element("chat-form").dispatch("submit");
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    expect(phone.calls).toHaveLength(2);
    await phone.call(1).respond(200, { state: roomView({ at: 1001, state: "paused" }) });
    await phone.flush();
    expect(phone.element("command-notice").textContent).toBe("Pause request accepted.");
    expect(phone.element("toggle").disabled).toBe(false);
    expect(phone.calls).toHaveLength(3);
    expect(phone.call(2).body() ?? "").toContain('"text":"hello"');
    await phone.call(2).respond(200, { state: roomView({ at: 1002, state: "paused" }) });
    await phone.flush();
    expect(phone.calls).toHaveLength(3);
    expect(phone.element("command-notice").textContent).toBe("Message sent.");
    expect(phone.element("playback-readout").textContent).toContain("Paused");
  });

  it("refreshes in place when the phone returns to the foreground, never by reloading", async () => {
    const phone = pairedPhone();
    phone.boot();
    expect(phone.calls).toHaveLength(1);
    expect(phone.call(0).path).toBe("/api/state");
    await phone.call(0).respond(200, { state: roomView({ at: 1000, positionMs: 5000 }) });
    await phone.flush();
    expect(phone.element("room").hidden).toBe(false);
    expect(phone.element("playback-readout").textContent).toBe("Playing · 0:05 / 10:00");

    // A hidden tab stops polling and does not refresh on its own.
    phone.setVisibility("hidden");
    phone.dispatchDocument("visibilitychange");
    phone.timers.tickIntervals();
    expect(phone.calls).toHaveLength(1);

    phone.setVisibility("visible");
    phone.dispatchDocument("visibilitychange");
    expect(phone.calls).toHaveLength(2);
    expect(phone.call(1).path).toBe("/api/state");
    expect(phone.call(1).init?.headers?.Authorization).toBe("Bearer tok-A");

    await phone.call(1).respond(200, { state: roomView({ at: 2000, positionMs: 12_000 }) });
    await phone.flush();
    expect(phone.element("playback-readout").textContent).toBe("Playing · 0:12 / 10:00");
    expect(phone.element("room").hidden).toBe(false);
    expect(phone.element("offline").hidden).toBe(true);
    expect(phone.timers.intervalCount()).toBe(1);
    expect(phone.reloads()).toBe(0);
  });

  it("never lets an older failed poll blank a view that arrived after it started", async () => {
    const phone = pairedPhone();
    phone.boot();
    const older = phone.call(0);
    void phone.remote.refresh();
    const newer = phone.call(1);
    expect(phone.calls).toHaveLength(2);

    await newer.respond(200, { state: roomView({ at: 2000, positionMs: 12_000 }) });
    await phone.flush();
    expect(phone.element("playback-readout").textContent).toBe("Playing · 0:12 / 10:00");

    await older.fail(new Error("connection reset"));
    await phone.flush();
    expect(phone.element("room").hidden).toBe(false);
    expect(phone.element("offline").hidden).toBe(true);
    expect(phone.element("connection").textContent).toBe("Live");
    expect(phone.element("playback-readout").textContent).toBe("Playing · 0:12 / 10:00");
    expect(phone.remote.state.viewAt).toBe(2000);
    expect(phone.reloads()).toBe(0);
  });

  it("still reports a loss when the newest poll fails, and recovers on the next success", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000, positionMs: 5000 }) });
    await phone.flush();

    void phone.remote.refresh();
    const superseded = phone.call(1);
    void phone.remote.refresh();
    const newest = phone.call(2);
    await newest.respond(200, { state: roomView({ at: 2000, positionMs: 12_000 }) });
    await phone.flush();
    await superseded.fail(new Error("connection reset"));
    await phone.flush();
    expect(phone.element("room").hidden).toBe(false);
    expect(phone.element("offline").hidden).toBe(true);

    void phone.remote.refresh();
    const lost = phone.call(3);
    await lost.fail(new Error("desktop unreachable"));
    await phone.flush();
    expect(phone.element("room").hidden).toBe(true);
    expect(phone.element("offline").hidden).toBe(false);
    expect(phone.element("connection").textContent).toBe("Offline");
    expect(phone.element("offline-reason").textContent).toContain("Movie Party is open on the desktop");

    void phone.remote.refresh();
    await phone.call(4).respond(200, { state: roomView({ at: 3000, positionMs: 30_000 }) });
    await phone.flush();
    expect(phone.element("offline").hidden).toBe(true);
    expect(phone.element("room").hidden).toBe(false);
    expect(phone.element("playback-readout").textContent).toBe("Playing · 0:30 / 10:00");
  });

  it("drops a command that belonged to an earlier pairing before it can touch current controls", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000, positionMs: 5000 }) });
    await phone.flush();
    expect(phone.element("toggle").getAttribute("data-action")).toBe("pause");

    // A pause starts under pairing A.
    phone.element("toggle").dispatch("click");
    await phone.flush();
    expect(phone.calls).toHaveLength(2);
    expect(phone.call(1).path).toBe("/api/command");
    expect(phone.call(1).init?.headers?.Authorization).toBe("Bearer tok-A");
    expect(phone.call(1).body() ?? "").toContain('"action":"pause"');

    // A chat queued behind it belongs to pairing A too.
    phone.element("chat-text").value = "still there?";
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    expect(phone.calls).toHaveLength(2);

    // The phone is paired again while the pause is still in flight.
    phone.element("pair-code").value = "123456";
    phone.element("pair-form").dispatch("submit");
    expect(phone.calls).toHaveLength(3);
    expect(phone.call(2).path).toBe("/api/pair");
    expect(phone.call(2).body() ?? "").toContain('"code":"123456"');
    await phone.call(2).respond(200, {
      token: "tok-B",
      deviceId: "dev-B",
      deviceName: "Phone B",
      state: roomView({ at: 50, positionMs: 60_000 }),
    });
    await phone.flush();
    expect(phone.remote.state.token).toBe("tok-B");
    expect(phone.element("playback-readout").textContent).toBe("Playing · 1:00 / 10:00");

    // The stale pause finishes with a state from pairing A.
    await phone.call(1).respond(200, { state: roomView({ at: 1500, positionMs: 0, state: "paused" }) });
    await phone.flush();
    expect(phone.element("playback-readout").textContent).toBe("Playing · 1:00 / 10:00");
    expect(phone.element("toggle").getAttribute("aria-label")).toBe("Pause");
    expect(phone.element("toggle").getAttribute("data-action")).toBe("pause");
    expect(phone.element("toggle").hasAttribute("data-busy")).toBe(false);
    expect(phone.element("connection").textContent).toBe("Live");
    expect(phone.element("room").hidden).toBe(false);
    expect(phone.remote.state.viewAt).toBe(50);
    expect(phone.element("chat-text").value).toBe("still there?");

    // The queued chat from pairing A never reached the desktop under pairing B.
    expect(phone.calls).toHaveLength(3);
    expect(phone.calls.map((call) => call.path)).toEqual(["/api/state", "/api/command", "/api/pair"]);
  });

  it("retries a lost command once, under the same request id, so it cannot chat twice", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000, positionMs: 5000 }) });
    await phone.flush();

    phone.element("chat-text").value = "on my way";
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    expect(phone.calls).toHaveLength(2);
    expect(phone.call(1).path).toBe("/api/command");
    const firstBody = JSON.parse(phone.call(1).body() ?? "{}") as {
      action?: string;
      text?: string;
      requestId?: string;
    };
    expect(firstBody.action).toBe("chat");
    expect(firstBody.text).toBe("on my way");
    expect(typeof firstBody.requestId).toBe("string");
    expect((firstBody.requestId ?? "").length).toBeGreaterThan(5);

    // The response is lost: the phone retries by itself, same id, once.
    await phone.call(1).fail(new Error("connection reset"));
    await phone.flush();
    expect(phone.calls).toHaveLength(3);
    expect(phone.call(2).path).toBe("/api/command");
    const retryBody = JSON.parse(phone.call(2).body() ?? "{}") as { requestId?: string };
    expect(retryBody.requestId).toBe(firstBody.requestId);

    await phone.call(2).respond(200, {
      state: {
        ...roomView({ at: 1200, positionMs: 6000 }),
        chat: [{ id: "m1", sender: "Phone A", body: "on my way" }],
      },
    });
    await phone.flush();
    expect(phone.element("chat-text").value).toBe("");
    expect(phone.calls).toHaveLength(3);
  });
});

