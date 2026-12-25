import { mockLinkResolution } from "./w1LinkMock";
import { providerRoomSnapshot } from "./room-fixture-state";
// Isolated UI fixture with mocked IPC; never launches Chrome or joins a room.
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type {
  AppSnapshot,
  GenericMediaCandidate,
  GenericRoomMedia,
} from "../backend/appRuntime";
import { ProviderStatusOverlay } from "../overlays/ProviderStatusOverlay";
import { useRoomChat } from "../chat/useRoomChat";
import { LobbyView } from "../views/LobbyView";
import { createCallTileSessionState } from "../overlays/callTileState";
import "../styles.css";
const eligibleYoutube = {
  enabled: true, chosen: true, canOpenManagedFallback: true, managedFallback: false,
  lease: null, command: null, metadata: null, error: 5,
};
// §M5B: `?role=HOST&provider=managed&manual=1` seeds the initial snapshot. The
// fixture's audit bar stays in the page flow below 1024px (not fixed over the
// lobby controls), so a phone-width check can scroll to and reach its toggles;
// URL params let the same states render at 390px.
// §M6A: `?generic=1&phase=ambiguous` renders a GENERIC_LINK room, whose only
// playback surface is the generic chooser (no provider content selection).
const genericCandidate = (
  token: string,
  over: Partial<GenericMediaCandidate> = {},
): GenericMediaCandidate => ({
  token,
  kind: "video",
  visible: true,
  inViewport: true,
  area: 921_600,
  playing: false,
  paused: true,
  ended: false,
  muted: false,
  looped: false,
  volume: 1,
  readyState: 4,
  durationFinite: true,
  hasSource: true,
  ...over,
});

const genericMediaFor = (phase: string): GenericRoomMedia => {
  switch (phase.toUpperCase()) {
    case "READY":
      return {
        phase: "READY",
        message: "This player does not allow playback-rate changes.",
        documents: 1,
        candidates: [genericCandidate("mp:0:movie")],
        selected: "mp:0:movie",
        capabilities: {
          playPause: true,
          seekable: true,
          setRate: false,
          durationFinite: true,
          buffered: true,
        },
      };
    case "EMPTY":
      return {
        phase: "EMPTY",
        message: "This page does not report a playable video or audio element.",
        documents: 1,
        candidates: [],
        selected: null,
        capabilities: null,
      };
    case "UNAVAILABLE":
      return {
        phase: "UNAVAILABLE",
        message: "The managed browser is not running for this link.",
        documents: 0,
        candidates: [],
        selected: null,
        capabilities: null,
      };
    case "SEARCHING":
      return {
        phase: "SEARCHING",
        message: null,
        documents: 0,
        candidates: [],
        selected: null,
        capabilities: null,
      };
    default:
      return {
        phase: "AMBIGUOUS",
        message: "Several players were found on this page. Choose the one showing the movie.",
        documents: 2,
        candidates: [
          genericCandidate("mp:0:movie", { playing: true, paused: false }),
          genericCandidate("mp:1:advert", { area: 65_536 }),
          genericCandidate("mp:0:trailer", { kind: "audio", area: 0 }),
        ],
        selected: null,
        capabilities: null,
      };
  }
};

function withQueryParams(snapshot: AppSnapshot): AppSnapshot {
  const params = new URLSearchParams(window.location.search);
  const role = params.get("role");
  const provider = params.get("provider");
  const manual = params.get("manual");
  const generic = params.get("generic") === "1";
  const managed = provider === "managed" || manual !== null;
  const netflix = provider === "netflix";
  const selection = snapshot.providerContent?.selection;
  return {
    ...snapshot,
    youtube: generic || netflix ? null : {
      ...eligibleYoutube,
      enabled: !managed,
      canOpenManagedFallback: !managed,
      managedFallback: managed,
    },
    room: {
      ...snapshot.room,
      role: role === "HOST" ? "HOST" : role === "GUEST" ? "GUEST" : snapshot.room.role,
    },
    provider: {
      ...snapshot.provider,
      ...(generic
        ? {
            mode: "GENERIC_LINK",
            providerId: null,
            url: "https://example.com/watch",
            state: "GENERIC_LINK · following this page's player",
            readiness: "READY" as const,
            genericMedia: genericMediaFor(params.get("phase") ?? "ambiguous"),
          }
        : {}),
      manualSync: manual === null ? snapshot.provider.manualSync : manual === "1",
      providerId: netflix ? "netflix" : snapshot.provider.providerId,
      url:
        netflix && selection
          ? "https://www.netflix.com/watch/80100172"
          : snapshot.provider.url,
      state: netflix ? "SYNCED · Provider playback confirmed" : snapshot.provider.state,
    },
    providerContent: generic
      ? null
      : netflix && selection && snapshot.providerContent
        ? {
            ...snapshot.providerContent,
            selection: {
              ...selection,
              provider: "netflix",
              content_id: "80100172",
              canonical_url: "https://www.netflix.com/watch/80100172",
              title: "Fixture title — isolated",
            },
            localState: "CONTENT_CONFIRMED",
          }
        : snapshot.providerContent,
  };
}

const initial = withQueryParams(providerRoomSnapshot);
mockWindows("main");
let fail = false;
// §M5B: the IPC mock lives outside React, so the component publishes its current
// snapshot here and the manual-sync answer carries the *current* fixture state
// (role, provider), not the initial one — otherwise the click would silently
// throw the view back to the guest/YouTube screen.
const current = { snapshot: initial };
mockIPC((command, payload) => {
  if (command === "resolve_link_capability") return mockLinkResolution(payload);
  if (command === "open_managed_youtube_fallback") {
    if (fail) throw new Error("Fixture: managed Chromium is unavailable.");
    return {
      ...current.snapshot,
      youtube: { ...eligibleYoutube, enabled: false, canOpenManagedFallback: false, managedFallback: true },
      provider: {
        ...current.snapshot.provider,
        state: "OPENING · Waiting for the selected browser video",
        readiness: "NAVIGATING",
      },
      providerContent: { ...current.snapshot.providerContent, localState: "OPENING" },
    };
  }
  if (command === "youtube_driver") {
    return { ...current.snapshot, youtube: { ...eligibleYoutube, error: null, canOpenManagedFallback: false } };
  }
  if (command === "open_official_provider_site") return undefined;
  if (command === "focus_provider_playback") {
    if (fail) throw new Error("Isolated fixture: Chrome is busy");
    return initial;
  }
  if (command === "get_provider_capabilities") {
    return [];
  }
  // §M6A: discovery and selection answer with the *current* room state so the
  // chooser's click is exercised end to end inside the fixture.
  if (command === "discover_generic_media") {
    return {
      ...current.snapshot,
      provider: {
        ...current.snapshot.provider,
        mode: "GENERIC_LINK",
        genericMedia: genericMediaFor("ready"),
      },
    };
  }
  if (command === "select_generic_media") {
    const token =
      (payload as { token?: string } | undefined)?.token ?? "mp:0:movie";
    const media = genericMediaFor("ready");
    return {
      ...current.snapshot,
      provider: {
        ...current.snapshot.provider,
        mode: "GENERIC_LINK",
        genericMedia: { ...media, selected: token },
      },
    };
  }
  // §M5B: the manual-sync switch is a real command; answer it so the banner and
  // its "resume" control can be exercised instead of throwing. The answer must
  // carry the *current* fixture state (role, provider), not the initial one, or
  // the click would silently throw the view back to the guest/YouTube screen.
  if (command === "set_provider_manual_sync") {
    const enabled = Boolean((payload as { enabled?: boolean } | undefined)?.enabled);
    return { ...current.snapshot, provider: { ...current.snapshot.provider, manualSync: enabled } };
  }
  throw new Error(`Unexpected fixture IPC: ${command}`);
});
function Fixture() {
  const [cinemaRecovery, setCinemaRecovery] = useState(false);
  const [snapshot, setSnapshot] = useState(initial);
  const chat = useRoomChat(snapshot, setSnapshot);
  current.snapshot = snapshot;
  const [call, setCall] = useState({ ...createCallTileSessionState(), isHidden: true });
  // §M5B: host-only provider controls were unreachable in a real session because
  // the snapshot emitted "Host" while the UI compares "HOST". This toggle renders
  // that path, so the host view is exercised and not just the guest one.
  const asHost = snapshot.room.role === "HOST";
  const withRole = (role: "HOST" | "GUEST"): AppSnapshot => ({
    ...snapshot,
    room: { ...snapshot.room, role },
  });
  const usingExternalProvider = snapshot.providerContent?.selection?.provider === "netflix";
  const withProvider = (provider: "youtube" | "netflix"): AppSnapshot => {
    const content = snapshot.providerContent;
    if (!content?.selection) return snapshot;
    const netflix = provider === "netflix";
    return {
      ...snapshot,
      youtube: netflix ? null : eligibleYoutube,
      providerContent: {
        ...content,
        selection: {
          ...content.selection,
          provider,
          content_id: netflix ? "80100172" : "abcdefghijk",
          canonical_url: netflix
            ? "https://www.netflix.com/watch/80100172"
            : "https://www.youtube.com/watch?v=abcdefghijk",
          title: netflix ? "Fixture title — isolated" : "Selected video — isolated fixture",
        },
      },
    };
  };
  return (
    <>
      <style>{`
        .fixture-audit-bar { position: fixed; z-index: 100; bottom: 0; left: 0; padding: 8px; background: #171322; color: #fff; }
        @media (max-width: 1023px) { .fixture-audit-bar { position: relative; } }
      `}</style>
      {cinemaRecovery ? (
        <ProviderStatusOverlay snapshot={snapshot} />
      ) : (
        <LobbyView
          snapshot={snapshot}
          chat={chat}
          onBack={() => {}}
          onReady={() => {
            setSnapshot((current) => ({
              ...current,
              participants: current.participants.map((participant) =>
                participant.id === "guest" ? { ...participant, mediaReady: true } : participant,
              ),
            }));
          }}
          onCinema={() => {}}
          onToggleSharedControls={() => {}}
          onSnapshot={setSnapshot}
          callTileSession={call}
          onCallTileSessionChange={setCall}
        />
      )}
      <aside className="fixture-audit-bar">
        Isolated mocked IPC fixture ·{" "}
        <button
          onClick={() => {
            fail = !fail;
          }}
        >
          Toggle retry failure
        </button>{" "}
        <button
          onClick={() => {
            setSnapshot(initial);
          }}
        >
          Reset authentication state
        </button>
        <button
          onClick={() => {
            const content = initial.providerContent;
            if (!content) return;
            setSnapshot({
              ...initial,
              youtube: { ...eligibleYoutube, enabled: false, canOpenManagedFallback: false, managedFallback: true },
              providerContent: {
                ...content,
                gestureRequired: true,
                playbackPhase: "FAILED",
                localState: "ERROR",
              },
              provider: {
                ...initial.provider,
                readiness: "ERROR",
                state: "Playback requires a click in managed Chrome",
              },
            });
          }}
        >
          Show playback restriction
        </button>
        <button
          onClick={() => {
            setCinemaRecovery(!cinemaRecovery);
          }}
        >
          Toggle cinema recovery
        </button>
        <button
          onClick={() => {
            setSnapshot(withRole(asHost ? "GUEST" : "HOST"));
          }}
        >
          {asHost ? "View as guest" : "View as host"}
        </button>
        <button
          onClick={() => {
            setSnapshot(withProvider(usingExternalProvider ? "youtube" : "netflix"));
          }}
        >
          {usingExternalProvider ? "Use YouTube content" : "Use Netflix content"}
        </button>
      </aside>
    </>
  );
}
const root = document.getElementById("root");
if (!root) throw new Error("Missing fixture root");
createRoot(root).render(<MotionProvider><Fixture /></MotionProvider>);
