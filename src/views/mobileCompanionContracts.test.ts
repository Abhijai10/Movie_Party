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
    expect(script).toContain("renderRoom(result.payload.state, seq)");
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
  protocolVersion: number;
  projection: { instance: string; revision: number; grantEpoch: number; roomGeneration: number; source: string; issuedAtMs: number };
  actions: string[];
  screen: string;
  room: { active: boolean; state: string; role: string; hostOnlyControls: boolean };
  playback: {
    state: string;
    transportAvailable: boolean;
    positionMs: number;
    durationMs: number | null;
    bufferedAheadMs: number | null;
    error: string | null;
  };
  participants: Array<{ name: string; role: string; connected: boolean; ready: boolean }>;
  chat: Array<{ id: string; sender: string; body: string }>;
  reactions: Array<{ id: string; sender: string; reaction: string }>;
  allowedReactions: string[];
  watchlist: Array<{ entryId: string; title: string; year: number; sourceKind: string; addedBy: string }>;
  schedules: Array<{ scheduleId: string; title: string; startsAtMs: number }>;
  pendingSchedule: { scheduleId:string;title:string;startsAtMs:number;revision:number }|null;
  device: { id: string; capabilities: string[] };
}

const GUEST_CAPABILITIES = ["viewRoom", "controlPlayback", "sendChat", "react", "watchlist", "schedule"];

function roomView(options: {
  at: number;
  revision?: number;
  instance?: string;
  roomGeneration?: number;
  grantEpoch?: number;
  source?: string;
  positionMs?: number;
  state?: string;
  role?: string;
  hostOnlyControls?: boolean;
  active?: boolean;
  transportAvailable?: boolean;
  capabilities?: string[];
}): RoomView {
  const playbackState = options.state ?? "playing";
  const active = options.active ?? true;
  const transportAvailable = options.transportAvailable ?? true;
  const hostOnlyControls = options.hostOnlyControls ?? true;
  const role = options.role ?? "host";
  const capabilities = options.capabilities ?? GUEST_CAPABILITIES;
  const actions = ["watchlist.watched", "schedule.cancel"];
  if (active) actions.push("chat", "react");
  if (active && transportAvailable && capabilities.includes("controlPlayback") && (role === "host" || !hostOnlyControls)) {
    if (playbackState === "playing") actions.push("pause", "seek");
    if (playbackState === "paused") actions.push("play", "seek");
  }
  return {
    serverTimeMs: options.at,
    protocolVersion: 2,
    projection: {
      instance: options.instance ?? "desk-A", revision: options.revision ?? options.at,
      grantEpoch: options.grantEpoch ?? 1, roomGeneration: options.roomGeneration ?? 1,
      source: options.source ?? "a".repeat(64), issuedAtMs: Math.max(0, options.at),
    },
    actions,
    screen: "cinema",
    room: { active, state: playbackState, role, hostOnlyControls },
    playback: {
      state: playbackState, transportAvailable,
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
    device: { id: "dev-A", capabilities },
  };
}

interface TapBody {
  protocolVersion: number;
  requestId: string;
  action: string;
  scheduleRevision?:number;
  scope: { instance: string; grantEpoch: number; roomGeneration: number | null; roomRole: string | null; source: string | null; issuedAtMs: number };
}

function tapBody(phone: RemotePage, index: number): TapBody {
  return JSON.parse(phone.call(index).body() ?? "{}") as TapBody;
}

function receipt(phone: RemotePage, index: number) {
  const body = tapBody(phone, index);
  return { protocolVersion: 2, accepted: true, requestId: body.requestId, action: body.action, scope: body.scope };
}

function complete(phone: RemotePage, index: number, view: RoomView | null) {
  return phone.call(index).respond(200, { state: view, receipt: receipt(phone, index) });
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
    await complete(phone, 1, roomView({ at: 1001, state: "paused" }));
    await phone.flush();
    expect(phone.element("command-notice").textContent).toBe("Pause request accepted.");
    expect(phone.element("toggle").disabled).toBe(false);
    expect(phone.calls).toHaveLength(3);
    expect(phone.call(2).body() ?? "").toContain('"text":"hello"');
    await complete(phone, 2, roomView({ at: 1002, state: "paused" }));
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
      state: { ...roomView({ at: 50, positionMs: 60_000 }), device: { id: "dev-B", capabilities: GUEST_CAPABILITIES } },
    });
    await phone.flush();
    expect(phone.remote.state.token).toBe("tok-B");
    expect(phone.element("playback-readout").textContent).toBe("Playing · 1:00 / 10:00");

    // The stale pause finishes with a state from pairing A.
    await complete(phone, 1, roomView({ at: 1500, positionMs: 0, state: "paused" }));
    await phone.flush();
    expect(phone.element("playback-readout").textContent).toBe("Playing · 1:00 / 10:00");
    expect(phone.element("toggle").getAttribute("aria-label")).toBe("Pause");
    expect(phone.element("toggle").getAttribute("data-action")).toBe("pause");
    expect(phone.element("toggle").hasAttribute("data-busy")).toBe(false);
    expect(phone.element("connection").textContent).toBe("Live");
    expect(phone.element("room").hidden).toBe(false);
    expect(phone.remote.state.viewAt).toBe(50);
    expect(phone.element("chat-text").value).toBe("");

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

    await complete(phone, 2, {
      ...roomView({ at: 1200, positionMs: 6000 }),
      chat: [{ id: "m1", sender: "Phone A", body: "on my way" }],
    });
    await phone.flush();
    expect(phone.element("chat-text").value).toBe("");
    expect(phone.calls).toHaveLength(3);
  });
});


describe("M41B versioned phone intents and ordered projections", () => {
  it("orders equal-wall and rollback projections by locked revision, then accepts a new desktop without reviving the old one", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000, revision: 1 }) });
    await phone.flush();
    void phone.remote.refresh();
    void phone.remote.refresh();
    await phone.call(2).respond(200, { state: roomView({ at: 1000, revision: 3, state: "paused" }) });
    await phone.call(1).respond(200, { state: roomView({ at: 1000, revision: 2 }) });
    await phone.flush();
    expect(phone.element("toggle").getAttribute("data-action")).toBe("play");
    void phone.remote.refresh();
    await phone.call(3).respond(200, { state: roomView({ at: 100, revision: 4 }) });
    await phone.flush();
    expect(phone.element("toggle").getAttribute("data-action")).toBe("pause");
    void phone.remote.refresh();
    void phone.remote.refresh();
    await phone.call(5).respond(200, { state: roomView({ at: 10, revision: 1, instance: "desk-B", state: "paused" }) });
    await phone.call(4).respond(200, { state: roomView({ at: 1001, revision: 999 }) });
    await phone.flush();
    expect(phone.element("toggle").getAttribute("data-action")).toBe("play");
    expect(phone.remote.state.viewAt).toBe(1);
  });

  it("keeps a queued pause's tap scope and action behind chat, never changes it into play", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000 }) });
    await phone.flush();
    phone.element("chat-text").value = "first";
    phone.element("chat-form").dispatch("submit");
    phone.element("toggle").dispatch("click");
    await phone.flush();
    expect(phone.calls).toHaveLength(2);
    await complete(phone, 1, roomView({ at: 1001 }));
    await phone.flush();
    const pause = tapBody(phone, 2);
    expect(pause.action).toBe("pause");
    expect(pause.scope.issuedAtMs).toBe(1000);
    expect(pause.scope.roomGeneration).toBe(1);
    expect(pause.scope.roomRole).toBe("host");
    expect(pause.scope.source).toBe("a".repeat(64));
    await complete(phone, 2, roomView({ at: 1002, state: "paused" }));
    await phone.flush();
    expect(phone.element("toggle").getAttribute("data-action")).toBe("play");
  });

  it("cancels queued and later replies across room/source/grant replacement while preserving a global watchlist tap", async () => {
    const phone = pairedPhone();
    phone.boot();
    const first = roomView({ at: 1000 });
    first.watchlist = [{ entryId: "w1", title: "Fixture film", year: 2000, sourceKind: "local", addedBy: "Host" }];
    await phone.call(0).respond(200, { state: first });
    await phone.flush();
    phone.element("chat-text").value = "room A";
    phone.element("chat-form").dispatch("submit");
    phone.element("toggle").dispatch("click");
    await phone.flush();
    // Earlier in-flight chat and queued pause both belong to room A.
    void phone.remote.refresh();
    const next = { ...roomView({ at: 1001, roomGeneration: 2 }), watchlist: first.watchlist };
    await phone.call(2).respond(200, { state: next });
    await phone.flush();
    expect(phone.element("chat-text").value).toBe("");
    await complete(phone, 1, first);
    await phone.flush();
    expect(phone.calls).toHaveLength(3);
    expect(phone.element("toggle").disabled).toBe(false);
    // Source replacement alone must also retire a queued transport intent.
    phone.element("chat-text").value = "room B";
    phone.element("chat-form").dispatch("submit");
    phone.element("toggle").dispatch("click");
    await phone.flush();
    void phone.remote.refresh();
    await phone.call(4).respond(200, { state: roomView({ at: 1002, roomGeneration: 2, source: "b".repeat(64) }) });
    await complete(phone, 3, next);
    await phone.flush();
    expect(phone.calls).toHaveLength(5);
    // A new grant retires the earlier unsent draft, even if role is unchanged.
    phone.element("chat-text").value = "private draft";
    void phone.remote.refresh();
    await phone.call(5).respond(200, { state: roomView({ at: 1003, roomGeneration: 2, grantEpoch: 2, source: "b".repeat(64) }) });
    await phone.flush();
    expect(phone.element("chat-text").value).toBe("");
  });

  it("never treats truncated or mismatched 200 as success; retries exact intent after reconnect and preserves a newer draft", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000 }) });
    await phone.flush();
    const input = phone.element("chat-text");
    input.value = "original";
    input.dispatch("input");
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    const original = phone.call(1).body();
    await phone.call(1).respond(200, null);
    await phone.flush();
    expect(phone.call(2).body()).toBe(original);
    await phone.call(2).respond(200, { state: roomView({ at: 1001 }), receipt: { ...receipt(phone, 2), requestId: "different" } });
    await phone.flush();
    expect(input.value).toBe("original");
    expect(phone.element("command-notice").textContent).toContain("could not be confirmed");
    input.value = "latest";
    input.dispatch("input");
    void phone.remote.refresh();
    await phone.call(3).respond(200, { state: roomView({ at: 1002 }) });
    await phone.flush();
    expect(phone.call(4).body()).toBe(original);
    await complete(phone, 4, roomView({ at: 1003 }));
    await phone.flush();
    expect(input.value).toBe("latest");
  });

  it("keeps earlier chat scroll on unchanged polling and erases sensitive UI on revoke or Forget", async () => {
    const phone = pairedPhone();
    phone.boot();
    const initial = roomView({ at: 1000 });
    initial.chat = [{ id: "m1", sender: "Fixture", body: "synthetic text" }];
    await phone.call(0).respond(200, { state: initial });
    await phone.flush();
    const chat = phone.element("chat");
    chat.scrollHeight = 900;
    chat.scrollTop = 50;
    void phone.remote.refresh();
    await phone.call(1).respond(200, { state: { ...initial, projection: { ...initial.projection, revision: 1001 } } });
    await phone.flush();
    expect(chat.scrollTop).toBe(50);
    phone.element("chat-text").value = "never retain";
    void phone.remote.refresh();
    await phone.call(2).respond(401, { error: { code: "MP-MOB-006" } });
    await phone.flush();
    expect(phone.element("chat-text").value).toBe("");
    expect(chat.textContent).toBe("");
    expect(phone.remote.state.token).toBeNull();
    expect(phone.window.localStorage.getItem("movieparty.remote.v1")).toBeNull();
    const second = pairedPhone();
    second.boot();
    await second.call(0).respond(200, { state: initial });
    await second.flush();
    second.element("chat-text").value = "forget me";
    second.element("unpair").dispatch("click");
    expect(second.element("chat-text").value).toBe("");
    expect(second.element("chat").textContent).toBe("");
  });

  it("refuses unknown or legacy projections and actions even with apparently enabled buttons", async () => {
    const phone = pairedPhone();
    phone.boot();
    const unknown = roomView({ at: 1000 });
    unknown.room.state = "new_unrecognized_state";
    unknown.playback.state = "unknown";
    unknown.actions = ["play", "pause", "seek"];
    await phone.call(0).respond(200, { state: unknown });
    await phone.flush();
    expect(phone.element("toggle").disabled).toBe(true);
    phone.element("toggle").dispatch("click");
    expect(phone.calls).toHaveLength(1);
    void phone.remote.refresh();
    await phone.call(1).respond(200, { state: { ...roomView({ at: 2000 }), protocolVersion: 1 } });
    await phone.flush();
    expect(phone.element("offline").hidden).toBe(false);
    expect(phone.element("toggle").disabled).toBe(true);
  });
});


describe("M41B global watchlist and physical UI authority", () => {
  it("keeps a global watchlist tap bound to the desktop while dropping the queued old-room transport", async () => {
    const phone = pairedPhone();
    phone.boot();
    const before = roomView({ at: 1000 });
    before.watchlist = [{ entryId: "w1", title: "Fixture", year: 2000, sourceKind: "local", addedBy: "Host" }];
    await phone.call(0).respond(200, { state: before });
    await phone.flush();
    phone.element("chat-text").value = "room A";
    phone.element("chat-form").dispatch("submit");
    phone.element("toggle").dispatch("click");
    const mark = phone.element("watchlist").findDescendant(node => node.textContent === "Mark watched");
    expect(mark).toBeDefined();
    mark?.dispatch("click");
    await phone.flush();
    void phone.remote.refresh();
    const replacement = { ...roomView({ at: 1001, roomGeneration: 2 }), watchlist: before.watchlist };
    await phone.call(2).respond(200, { state: replacement });
    await complete(phone, 1, before);
    await phone.flush();
    expect(phone.calls).toHaveLength(4);
    const sent = tapBody(phone, 3);
    expect(sent.action).toBe("watchlist.watched");
    expect(sent.scope.roomGeneration).toBeNull();
    expect(sent.scope.roomRole).toBeNull();
    expect(sent.scope.source).toBeNull();
    expect(sent.scope.issuedAtMs).toBe(1000);
    await complete(phone, 3, { ...replacement, projection: { ...replacement.projection, revision: 1002 }, watchlist: [] });
    await phone.flush();
    expect(phone.calls).toHaveLength(4);
    expect(phone.element("watchlist-count").textContent).toBe("0");
  });

  it("retains a newer identical draft revision and never regards a refusal as success", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000 }) });
    await phone.flush();
    const input = phone.element("chat-text");
    input.value = "same words";
    input.dispatch("input");
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    input.value = "edited";
    input.dispatch("input");
    input.value = "same words";
    input.dispatch("input");
    await complete(phone, 1, roomView({ at: 1001 }));
    await phone.flush();
    expect(input.value).toBe("same words");
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    await phone.call(2).respond(403, { error: { code: "MP-MOB-007" } });
    await phone.flush();
    expect(input.value).toBe("same words");
    expect(phone.element("command-notice").textContent).toContain("changed this phone's access");
  });
});


describe("M41B retired queue and lost acknowledgements", () => {
  it("starts a new room's command without waiting for a superseded request and never lets the late reply clear its busy state", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000 }) });
    await phone.flush();
    phone.element("chat-text").value = "old";
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    void phone.remote.refresh();
    const replacement = roomView({ at: 1001, roomGeneration: 2 });
    await phone.call(2).respond(200, { state: replacement });
    await phone.flush();
    phone.element("toggle").dispatch("click");
    await phone.flush();
    expect(phone.calls).toHaveLength(4);
    expect(tapBody(phone, 3).scope.roomGeneration).toBe(2);
    expect(phone.element("toggle").hasAttribute("data-busy")).toBe(true);
    await complete(phone, 1, roomView({ at: 1002 }));
    await phone.flush();
    expect(phone.element("toggle").hasAttribute("data-busy")).toBe(true);
    await complete(phone, 3, roomView({ at: 1003, roomGeneration: 2, state: "paused" }));
    await phone.flush();
    expect(phone.element("toggle").hasAttribute("data-busy")).toBe(false);
  });

  it("reuses the tap ID and target for timeout-after-commit even when the fetch aborts", async () => {
    const phone = pairedPhone();
    phone.boot();
    await phone.call(0).respond(200, { state: roomView({ at: 1000 }) });
    await phone.flush();
    phone.element("chat-text").value = "exact";
    phone.element("chat-form").dispatch("submit");
    await phone.flush();
    const abort = new Error("timeout after commit");
    abort.name = "AbortError";
    await phone.call(1).fail(abort);
    await phone.flush();
    expect(tapBody(phone, 2)).toEqual(tapBody(phone, 1));
    await complete(phone, 2, roomView({ at: 1001 }));
    await phone.flush();
    expect(phone.element("chat-text").value).toBe("");
  });
});

interface GeneratedWireCase {
  name: string;
  view: RoomView;
  expected: string[];
}

// The checked-in JSON is captured, not a handwritten parallel schema. The
// native local gate sets MP_PHONE_WIRE_CAPTURE and verifies freshly serialized
// HTTP responses from the actual Rust projector (including native and guest).
function generatedWire(): GeneratedWireCase[] {
  const fresh = process.env.MP_PHONE_WIRE_CAPTURE;
  const paths = fresh
    ? [fresh, fresh.slice(0, -5) + ".native.json", fresh.slice(0, -5) + ".guest.json", fresh.slice(0,-5)+".schedule.json"]
    : ["src/test-ui/mobileWireV2.generated.json"];
  return paths.flatMap(path => JSON.parse(readFileSync(path, "utf8")) as GeneratedWireCase[]);
}

describe("M41B generated Rust -> shipped JS contract", () => {
  it("runs each actual Rust case, including ready/playing/paused/manual/missing source and authenticated guest policy", async () => {
    const cases = generatedWire();
    expect(cases.map(entry => entry.name)).toContain("native-playing");
    expect(cases.map(entry => entry.name)).toContain("guest-auth-granted");
    expect(cases.map(entry => entry.name)).toContain("missing-source");
    expect(cases.length).toBeGreaterThanOrEqual(20);
    for (const { name, view, expected } of cases) {
      const phone = loadRemotePage({ html: page, script });
      phone.seedCredential({ token: "synthetic-contract-token", deviceId: view.device.id });
      phone.boot();
      await phone.call(0).respond(200, { state: view });
      await phone.flush();
      expect(phone.element("room").hidden, name).toBe(false);
      const toggle = expected.includes("pause") ? "pause" : expected.includes("play") ? "play" : null;
      expect(phone.element("toggle").disabled, name).toBe(toggle === null);
      expect(phone.element("seek-forward").disabled, name).toBe(!expected.includes("seek"));
      if (["home", "created", "lobby", "ended", "error", "manual", "unknown-player", "missing-source"].includes(name)) {
        expect(phone.element("transport").hidden, name).toBe(true);
      }
      if (toggle) {
        expect(phone.element("toggle").getAttribute("data-action"), name).toBe(toggle);
        phone.element("toggle").dispatch("click");
        await phone.flush();
        const sent = tapBody(phone, 1);
        expect(sent.action, name).toBe(toggle);
        expect(sent.scope.instance, name).toBe(view.projection.instance);
        expect(sent.scope.roomGeneration, name).toBe(view.projection.roomGeneration);
        expect(sent.scope.roomRole, name).toBe(view.room.role);
        expect(sent.scope.source, name).toBe(view.projection.source);
      } else {
        phone.element("toggle").dispatch("click");
        phone.element("seek-forward").dispatch("click");
        await phone.flush();
        expect(phone.calls.length, name).toBe(1);
      }
      if(name==="guest-retimed-schedule"){
        expect(view.pendingSchedule?.revision).toBe(1);
        const accept=phone.element("schedule-plans").findDescendant(node=>node.textContent==="Accept");
        expect(accept).toBeDefined();
        accept?.dispatch("click");await phone.flush();
        const payload=tapBody(phone,1);
        expect(payload.action).toBe("schedule.respond");
        expect(payload.scheduleRevision).toBe(1);
      }
      // Explicitly dispose deterministic timers; no real network.
      phone.element("unpair").dispatch("click");
    }
  });
});
