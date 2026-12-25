// Test-only fixture for the phone remote page. Never imported by the app.
//
// The real page is served by the Rust server on the desktop's Tailscale address,
// so a browser check cannot reach one here. This harness injects the page's own
// markup (fetched from src-tauri/mobile-web/index.html, so there is one copy of
// it), loads the page's own script and stylesheet, and renders a room state the
// server would send. The pairing screen is checked by opening index.html
// directly.
import type { MobileRoomView } from "./mobileRemoteFixtureTypes";

declare global {
  interface Window {
    MOVIE_PARTY_REMOTE_FIXTURE?: boolean;
    MoviePartyRemote?: {
      boot: () => void;
      renderRoom: (view: MobileRoomView) => void;
    };
  }
}

function loadScript(src: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const script = document.createElement("script");
    script.src = src;
    script.onload = () => {
      resolve();
    };
    script.onerror = () => {
      reject(new Error(`could not load ${src}`));
    };
    document.head.appendChild(script);
  });
}

const now = Date.now();

const view: MobileRoomView = {
  serverTimeMs: now,
  protocolVersion: 2,
  projection: { instance: "visual-fixture", revision: 1, grantEpoch: 1, roomGeneration: 1, source: "a".repeat(64), issuedAtMs: 1 },
  actions: ["pause", "seek", "chat", "react", "watchlist.watched"],
  screen: "cinema",
  room: { active: true, state: "playing", role: "host", hostOnlyControls: true },
  playback: {
    state: "playing",
    transportAvailable: true,
    positionMs: 1_832_000,
    durationMs: 6_420_000,
    bufferedAheadMs: 42_000,
    error: null,
  },
  participants: [
    { name: "Ann", role: "host", connected: true, ready: true },
    { name: "Ravi", role: "guest", connected: true, ready: true },
  ],
  chat: [
    { id: "c1", sender: "Ann", body: "Pausing when the tea is ready." },
    { id: "c2", sender: "Ravi", body: "Back in two." },
  ],
  reactions: [{ id: "r1", sender: "Ravi", reaction: "😂" }],
  allowedReactions: ["😂", "❤️", "😮", "🔥", "😭", "👏"],
  watchlist: [
    { entryId: "w1", title: "In the Mood for Love", year: 2000, sourceKind: "local", addedBy: "Ann" },
    { entryId: "w2", title: "Heat", year: 1995, sourceKind: "local", addedBy: "Ravi" },
  ],
  schedules: [
    { scheduleId: "s1", title: "In the Mood for Love (2000)", startsAtMs: now + 86_400_000, status: "planned" },
  ],
  pendingSchedule: null,
  device: {
    id: "d1",
    name: "Living room phone",
    platform: "iOS",
    capabilities: ["viewRoom", "controlPlayback", "sendChat", "react", "watchlist"],
  },
  error: null,
};

async function main() {
  // The dev server does not watch src-tauri/, so it can keep serving the copy of
  // a page asset it cached before the page was edited. A unique query string on
  // every read makes the fixture render the files as they are on disk.
  const stamp = String(Date.now());
  const response = await fetch("/src-tauri/mobile-web/index.html?fixture=" + stamp);
  const markup = await response.text();
  const parsed = new DOMParser().parseFromString(markup, "text/html");
  const remote = parsed.getElementById("remote");
  if (!remote) throw new Error("phone remote fixture: index.html has no #remote");
  const label = document.createElement("p");
  label.className = "fineprint";
  label.textContent = "Preview · simulated laptop";
  remote.prepend(label);
  document.body.replaceChildren(remote);

  // Answer the page's own API the way the Rust server would, so a click in the
  // fixture is a real round trip through the page's code: pause moves the room
  // and the page re-renders from the answer, exactly as on a phone.
  const room = structuredClone(view);
  const respond = (payload: unknown, status = 200): Promise<Response> =>
    Promise.resolve(
      new Response(JSON.stringify(payload), {
        status,
        headers: { "Content-Type": "application/json" },
      }),
    );
  const fail = () => respond({ error: { code: "MP-MOB-010", message: "Unknown request." } }, 400);
  const urlOf = (input: RequestInfo | URL): string => {
    if (typeof input === "string") return input;
    return input instanceof URL ? input.href : input.url;
  };
  const readBody = (init?: RequestInit): { action?: string; deltaMs?: number; text?: string; requestId?: string; scope?: unknown } => {
    const raw = init?.body;
    return typeof raw === "string"
      ? (JSON.parse(raw) as { action?: string; deltaMs?: number; text?: string; requestId?: string; scope?: unknown })
      : {};
  };

  globalThis.fetch = (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const url = urlOf(input);
    if (url.endsWith("/api/state")) { room.projection.revision += 1; return respond({ state: room, device: room.device }); }
    if (url.endsWith("/api/command")) {
      const body = readBody(init);
      if (body.action === "pause" || body.action === "play") {
        const next = body.action === "pause" ? "paused" : "playing";
        room.playback.state = next;
        room.room.state = next;
        room.actions = [next === "paused" ? "play" : "pause", "seek", "chat", "react", "watchlist.watched"];
      }
      if (body.action === "seek") {
        room.playback.positionMs = Math.max(0, room.playback.positionMs + (body.deltaMs ?? 0));
      }
      // The desktop answers a command with the new room state, so a reaction
      // shows on this phone the moment it lands, exactly as it does live. The
      // phone is the host's own device here, the common case.
      if (body.action === "react" && body.text) {
        const id = "r" + String(room.reactions.length + 1);
        room.reactions = [...room.reactions, { id, sender: "Ann", reaction: body.text }];
      }
      if (body.action === "chat" && body.text) {
        const id = "c" + String(room.chat.length + 1);
        room.chat = [...room.chat, { id, sender: "Ann", body: body.text }];
      }
      room.projection.revision += 1;
      return respond({ state: room, device: room.device, receipt: {
        protocolVersion: 2, accepted: true, requestId: body.requestId, action: body.action, scope: body.scope,
      } });
    }
    return fail();
  };

  // The page boots the way it does on a phone: a stored credential, then a
  // poll. The stub above answers that poll with the room state.
  window.localStorage.setItem(
    "movieparty.remote.v1",
    JSON.stringify({ token: "fixture-token", deviceId: "d1", deviceName: "Living room phone" }),
  );
  window.MOVIE_PARTY_REMOTE_FIXTURE = true;
  await loadScript("/src-tauri/mobile-web/app.js?fixture=" + stamp);
  const api = window.MoviePartyRemote;
  if (!api) throw new Error("phone remote fixture: app.js did not register");
  api.boot();
}

void main();
