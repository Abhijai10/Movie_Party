// Isolated visual fixture; no real room, Chrome, player or provider results.
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type { AppSnapshot, ProviderCapability } from "../backend/appRuntime";
import { CinemaView } from "../views/CinemaView";
import { useRoomChat } from "../chat/useRoomChat";
import { LobbyView } from "../views/LobbyView";
import { ReadyCheckView } from "../views/ReadyCheckView";
import { createCallTileSessionState } from "../overlays/callTileState";
import "../styles.css";
const initial: AppSnapshot = {
  revision: 1,
  sessionGeneration: 1,
  screen: "CINEMA",
  room: {
    active: true,
    roomId: "fixture",
    inviteCode: null,
    role: "HOST",
    state: "LOBBY",
    hostOnlyControls: true,
    sharedControls: false,
    strictSync: true,
  },
  participants: [
    {
      id: "host",
      displayName: "Host fixture",
      role: "HOST",
      connected: true,
      mediaReady: false,
      cameraEnabled: false,
      microphoneEnabled: false,
      bufferAheadMs: 0,
    },
    {
      id: "guest",
      displayName: "Guest fixture",
      role: "GUEST",
      connected: true,
      mediaReady: false,
      cameraEnabled: false,
      microphoneEnabled: false,
      bufferAheadMs: 0,
    },
  ],
  media: null,
  transfer: null,
  buffer: { guestBufferAheadMs: 0, percent: 0, bufferingParticipant: null },
  sync: {
    roomState: "LOBBY",
    strictSyncPaused: true,
    positionMs: 0,
    estimatedDriftMs: 0,
    clockCalibrated: false,
    correctionCount: 0,
    recentCorrections: [],
    pendingOperation: null,
  },
  network: {
    transport: "QUIC",
    path: "Isolated fixture",
    goodputBps: 0,
    rttMs: null,
    connected: true,
  },
  call: {
    mode: "OFF",
    status: "unavailable",
    connected: false,
    camera: { enabled: false, tier: "D", width: 0, height: 0, fps: 0, targetBitrateBps: 0 },
    microphone: { enabled: false },
    cameraNotice: null,
  },
  callSignals: [],
  provider: {
    mode: "PROVIDER_SYNC",
    providerId: "youtube",
    url: "https://www.youtube.com/watch?v=abcdefghijk",
    state: "AUTH_REQUIRED · Sign in on the provider's Chrome page, then open the host's title",
    readiness: "LOGIN_REQUIRED",
    manualSync: false,
  },
  providerContent: {
    selection: {
      version: 2,
      provider: "youtube",
      content_id: "abcdefghijk",
      canonical_url: "https://www.youtube.com/watch?v=abcdefghijk",
      title: "YouTube player — isolated layout fixture",
      state_epoch: "fixture",
      host_sequence: 2,
      content_revision: 2,
    },
    localState: "AUTH_REQUIRED",
    peerState: "CONTENT_CONFIRMED",
  },
  chat: [],
  reactions: [],
  ghostMode: false,
  privacyMode: false,
  lastRecovery: null,
  error: null,
  player: {
    state: "IDLE",
    positionMs: 0,
    durationMs: null,
    volume: 1,
    playbackRate: 1,
    bufferedAheadMs: null,
    errorMessage: null,
    presentation: {
      mode: "UNAVAILABLE",
      platform: "fixture",
      bridge: "fixture",
      resizeManaged: false,
      ipcManaged: false,
      lifecycleManaged: false,
      message: "Isolated fixture",
    },
  },
  playback: {
    adapter: "youtubeEmbed",
    lifecycle: "idle",
    media: null,
    positionMs: 0,
    durationMs: null,
    playbackRate: 1,
    capabilities: [
      "load",
      "unload",
      "play",
      "pause",
      "seek",
      "setRate",
      "reportPosition",
      "reportDuration",
      "reportBuffer",
      "reportReadiness",
      "reportEndOfMedia",
      "reportErrors",
    ],
    error: null,
    limitation: null,
  },
  pendingGuestSchedule: null,
  retentionPrompt: null,
  watchlist: [],
};

initial.youtube = {
  enabled: true,
  chosen: true,
  canOpenManagedFallback: false,
  managedFallback: false,
  lease: null,
  command: null,
  metadata: null,
  error: 153,
};
const captureStyle = document.createElement("style");
captureStyle.textContent =
  "* { animation: none !important; transition: none !important; } [style*=opacity] { opacity: 1 !important; }";
document.head.appendChild(captureStyle);
mockWindows("main");
// Typed, so a capability payload cannot silently drift from the real shape.
// Production reports 14 operations; the fixture keeps one per evidence tier.
const capabilities: ProviderCapability[] = [
  {
    id: "youtube",
    displayName: "YouTube",
    supportLevel: "PARTIAL",
    titleResolution: "DIRECT_URL", playbackMethod: "YOUTUBE_EMBED",
    syncAvailable: true,
    sharedAvailable: false,
    sharedReason:
      "Provider Shared is experimental and unavailable until capture is verified on this device.",
    verification: "LIVE_VERIFIED_MACOS_PARTIAL",
    actions: [
      {
        operation: "seek_command",
        evidence: "LIVE_VERIFIED",
        note: "Live run required the playhead to actually move.",
      },
      {
        operation: "consensus_playback",
        evidence: "AUTOMATED_ONLY",
        note: "Loopback QUIC with synthetic observations.",
      },
      {
        operation: "two_device_sync",
        evidence: "UNVERIFIED",
        note: "No two-device session has ever run.",
      },
    ],
  },
];
mockIPC((command) => {
  if (command === "get_provider_capabilities") return capabilities;
  if (command === "youtube_driver")
    return { ...initial, youtube: { ...initial.youtube, enabled: true, error: null, managedFallback: false } };
  if (command === "open_official_provider_site") return undefined;
  return null;
});
const fixtureYoutube = initial.youtube;
const fixtureProvider = initial.providerContent;
const journeyPreview = { ...fixtureYoutube, previewVideoId: "abcdefghijk", error: null };
const journeyConfirmed: NonNullable<AppSnapshot["providerContent"]> = {
  ...fixtureProvider, selection: fixtureProvider?.selection ?? null,
  peerState: "CONTENT_CONFIRMED", localState: "PLAYBACK_READY",
};

function Fixture() {
  const params = new URLSearchParams(location.search);
  const journey = params.has("journey");
  const [snapshot, setSnapshot] = useState<AppSnapshot>(() => {
    if (!journey) return initial;
    return { ...initial, screen: "LOBBY", providerContent: null,
      youtube: journeyPreview };
  }),
    [call, setCall] = useState({ ...createCallTileSessionState(), isHidden: true });
  const page = journey ? snapshot.screen.toLowerCase() : params.get("page");
  const props = {
    snapshot,
    onSnapshot: setSnapshot,
    chat: useRoomChat(snapshot, setSnapshot),
    callTileSession: call,
    onCallTileSessionChange: setCall,
  };
  return (
    <>
      {journey && page === "lobby" && snapshot.youtube?.previewVideoId && (
        <div aria-label="Owned test inputs">
          <button data-testid="simulate-player-confirmed" onClick={() => { setSnapshot((current) => ({
            ...current, providerContent: journeyConfirmed, youtube: { ...journeyPreview, previewVideoId: undefined },
          })); }}>Deliver verified official player fixture</button>
          <button data-testid="simulate-player-unavailable" onClick={() => { setSnapshot((current) => ({
            ...current, youtube: { ...journeyPreview, error: 150 },
          })); }}>Deliver embedding denial fixture</button>
        </div>
      )}
      {page === "lobby" ? (
        <LobbyView
          {...props}
          onBack={() => undefined}
          onReady={() => { setSnapshot((current) => ({ ...current, screen: "READY_CHECK" })); }}
          onCinema={() => { setSnapshot((current) => ({ ...current, screen: "CINEMA" })); }}
          onToggleSharedControls={() => undefined}
        />
      ) : page === "ready" || page === "ready_check" ? (
        <ReadyCheckView
          {...props}
          onBack={() => undefined}
          onStarted={() => undefined}
          onRequestCountdown={() => undefined}
        />
      ) : (
        <CinemaView {...props} onLeave={() => undefined} />
      )}
    </>
  );
}
const root = document.getElementById("root");
if (root)
  createRoot(root).render(
    <MotionProvider>
      <Fixture />
    </MotionProvider>,
  );
