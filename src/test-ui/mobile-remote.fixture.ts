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
  protocolVersion: 1,
  screen: "cinema",
  room: { state: "playing", role: "guest", inviteCode: "7QK2", hostOnlyControls: true },
  playback: {
    state: "playing",
    positionMs: 1_832_000,
    durationMs: 6_420_000,
    bufferedAheadMs: 42_000,
    error: null,
  },
  participants: [
    { id: "p1", name: "Ann", role: "host", connected: true, ready: true },
    { id: "p2", name: "Ravi", role: "guest", connected: true, ready: true },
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
    { scheduleId: "s1", mediaId: "m1", startsAtMs: now + 86_400_000, status: "planned" },
  ],
  device: {
    id: "d1",
    name: "Living room phone",
    platform: "iOS",
    capabilities: ["viewRoom", "controlPlayback", "sendChat", "react", "watchlist"],
  },
  error: null,
};

async function main() {
  const response = await fetch("/src-tauri/mobile-web/index.html");
  const markup = await response.text();
  const parsed = new DOMParser().parseFromString(markup, "text/html");
  const remote = parsed.getElementById("remote");
  if (!remote) throw new Error("phone remote fixture: index.html has no #remote");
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
  const readBody = (init?: RequestInit): { action?: string; deltaMs?: number } => {
    const raw = init?.body;
    return typeof raw === "string" ? (JSON.parse(raw) as { action?: string; deltaMs?: number }) : {};
  };

  globalThis.fetch = (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const url = urlOf(input);
    if (url.endsWith("/api/state")) return respond({ state: room, device: room.device });
    if (url.endsWith("/api/command")) {
      const body = readBody(init);
      if (body.action === "pause") room.playback.state = "paused";
      if (body.action === "play") room.playback.state = "playing";
      if (body.action === "seek") {
        room.playback.positionMs = Math.max(0, room.playback.positionMs + (body.deltaMs ?? 0));
      }
      return respond({ state: room, device: room.device });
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
  await loadScript("/src-tauri/mobile-web/app.js");
  const api = window.MoviePartyRemote;
  if (!api) throw new Error("phone remote fixture: app.js did not register");
  api.boot();
}

void main();
