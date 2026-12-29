import { mockLinkResolution } from "./w1LinkMock";
// Isolated hosted-UI fixture. Uses production views and synthetic IPC, not the desktop runtime.
import { createRoot } from "react-dom/client";
import { useEffect, useState } from "react";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useRoomChat } from "../chat/useRoomChat";
import { createCallTileSessionState } from "../overlays/callTileState";
import { MotionProvider } from "../components/mp/MotionProvider";
import { LoadingState } from "../components/LoadingState";
import { ErrorScreenView } from "../views/ErrorScreenView";
import { SettingsView } from "../views/SettingsView";
import { TailscaleSetupView } from "../views/TailscaleSetupView";
import { FirstRunView } from "../views/FirstRunView";
import { CinemaView } from "../views/CinemaView";
import { RoomModeControls, useRoomModes } from "../components/mp/RoomModeControls";
import { idleRoomCall } from "../call/useRoomCall";
import { LobbyView } from "../views/LobbyView";
import { ReadyCheckView } from "../views/ReadyCheckView";
import { ScheduleView } from "../views/ScheduleView";
import { EndPartyConfirmView } from "../views/EndPartyConfirmView";
import { IncomingInvitation } from "../invites/IncomingInvitation";
import { ReconnectOverlay } from "../overlays/ReconnectOverlay";
import { providerRoomSnapshot } from "./room-fixture-state";
import type { AppMetadataInfo, AppSnapshot, PlaybackAdvancedSnapshot, ProviderCapability, TailscaleReadiness } from "../backend/appRuntime";
import { DEFAULT_SUBTITLE_STYLE } from "../playback/personalization";
import "../styles.css";

const offline: TailscaleReadiness = {
  state: "STOPPED", code: "MP-NET-TS-003", ip: null, deviceName: null,
  message: "The service responded but did not report an active connection.",
};
const snapshot: AppSnapshot = {
  ...providerRoomSnapshot,
  provider: { ...providerRoomSnapshot.provider, providerId: null, url: null },
  providerContent: null,
  participants: providerRoomSnapshot.participants.map((member, index) => ({
    ...member,
    displayName: index === 0 ? "Isolated Host" : "A long participant display name that must wrap instead of hiding the action",
  })),
};
const provider: ProviderCapability = {
  id: "netflix", displayName: "Netflix", supportLevel: "PARTIAL",
  titleResolution: "DIRECT_URL", playbackMethod: "YOUTUBE_EMBED", syncAvailable: true, sharedAvailable: false,
  sharedReason: "Synthetic evidence only; no account opened.", verification: "EXTERNAL_VERIFICATION_PENDING",
  actions: [],
};
let callFixture = {
  ...snapshot, screen: "CINEMA",
  call: { ...snapshot.call, mode: "VOICE_ONLY" as const,
    microphone: { enabled: true } },
};
if(new URLSearchParams(location.search).get("role")==="host"){
  callFixture={...callFixture,room:{...callFixture.room,role:"HOST"}};
}
const emptyPlayback: PlaybackAdvancedSnapshot = {
  revision: 1, qualityScope: null, qualityMode: "original", qualityTier: "original",
  sourceHeight: 0, ladder: [], source: null, rendition: null, transcode: null,
  subtitles: { active: false, format: null, language: null, style: DEFAULT_SUBTITLE_STYLE },
  effectiveSubtitle: [], pip: { active: false, adapter: null, reportsPosition: false, closesOnRouteChange: true },
  sharing: { sharing: false, active: null, history: [] },
  liveSamples: 0, playing: false, isHost: false, transferActive: false, encoderAvailable: false,
  modes: [], budgets: [], lastRefusal: null,
};
const malformedPlaybackReply = new URLSearchParams(window.location.search).get("playback-reply") === "null";
let ghostBeforePrivacy = false;
let fullscreen = false;
let manualPanelLease: string | null = null;
mockWindows("main");
mockIPC((name, args) => {
  if (name === "resolve_link_capability") return mockLinkResolution(args);
  const enabled = Boolean((args as { enabled?: boolean } | undefined)?.enabled);
  switch (name) {
    case "plugin:window|is_fullscreen": return fullscreen;
    case "plugin:window|set_fullscreen":
      fullscreen = Boolean((args as { value?: boolean } | undefined)?.value);
      window.dispatchEvent(new Event("fixture-fullscreen"));
      return null;
    case "set_ghost_mode":
      callFixture = { ...callFixture, ghostMode: enabled };
      return callFixture;
    case "set_privacy_mode":
      if (enabled) ghostBeforePrivacy = callFixture.ghostMode;
      callFixture = { ...callFixture, privacyMode: enabled, ghostMode: enabled || ghostBeforePrivacy,
        call: { ...callFixture.call, microphone: { enabled: false } } };
      return callFixture;
    case "attach_native_video_surface":
    case "detach_native_video_surface":
    case "resize_native_video_surface":
      return callFixture;
    case "manual_companion_window": {
      // Synthetic acknowledgement only; no native window manipulation.
      const request = (args as { request: { kind: string; lease: string } }).request;
      if (request.kind === "float" && !manualPanelLease) {
        manualPanelLease = request.lease;
        return "floating";
      }
      if (request.kind === "dock") {
        if (manualPanelLease === request.lease) manualPanelLease = null;
        return "docked";
      }
      return "unavailable";
    }
    case "get_tailscale_readiness": return offline;
    case "get_prerequisite_statuses": return [
      { id: "player", label: "Movie playback", state: "OK", detail: "Synthetic fixture" },
      { id: "microphone", label: "Microphone", state: "NOT_REQUESTED", detail: "Not requested here" },
    ];
    case "playback_advanced_snapshot":
    case "note_playback_advanced_source":
      return malformedPlaybackReply ? null : emptyPlayback;
    case "get_provider_capabilities": return [provider];
    case "list_provider_diagnostics": return [];
    case "requested_sites":
    case "requested_site_statuses": {
      // Local frontend fixture, never used for native validation or evidence.
      const edit=(args as {edit:{op:string;homepage?:string}}).edit;
      const parsed:unknown=JSON.parse(localStorage.getItem("m41-owned-requested-sites")??"[]");
      const list=Array.isArray(parsed)?parsed.filter((s):s is string=>typeof s==="string"):[];
      const response = (values: string[]) => name === "requested_sites" ? values : values.map(homepage=>({homepage,route:"unverifiedOrigin",contacted:false,inCinemaEnabled:false}));
      if(edit.op==="list")return response(list);
      if(edit.homepage!=="https://classroom.example.org")throw new Error("Use a public HTTPS homepage only.");
      const next=edit.op==="add"?[...new Set([...list,edit.homepage])]:list.filter(s=>s!==edit.homepage);
      localStorage.setItem("m41-owned-requested-sites",JSON.stringify(next));return response(next);
    }
    case "browser_preferences": return { preferred: "managed", overrides: {}, connectionLabels: {}, confirmedSetup: {} };
    case "browser_availability": return [];
    case "mobile_status": return { enabled: false, address: null, port: 0, url: null,
      pairingCode: null, pairingSecondsLeft: null, devices: [], protocolVersion: 1, maxDevices: 2, error: null };
    case "companion_status": return { listening: false, port: 0, pairingCode: null,
      paired: false, browser: null, protocol: 1, granted: [], refused: [], error: null, guidance: null };
    case "app_metadata": return {
      appName: "Movie Party", appVersion: "0.9.13", gitSha: "fixture-build",
      protocolMajor: 1, protocolMinor: 0,
    } satisfies AppMetadataInfo;
    default: return null;
  }
}, { shouldMockEvents: true });

function Fixture() {
  const params = new URLSearchParams(window.location.search);
  const view = params.get("view");
  const [state, setState] = useState(view === "manual-lobby" ? {
    ...snapshot, screen: "LOBBY", privacyMode: params.has("private"), ghostMode: params.has("private"),
    room: { ...snapshot.room, active: true, role: "HOST" as const, state: "LOBBY" as const },
    media: null, directVideo: null, youtube: null, providerContent: null,
    provider: { ...snapshot.provider, mode: "MANUAL_WEBSITE" as const, providerId: null, url: null },
    sync: { ...snapshot.sync, roomState: "LOBBY" as const },
  } : view === "call-modes" ? callFixture : view === "ready-clock" ? {
    ...snapshot, screen: "READY_CHECK", readyVote: "pending",
    room: { ...snapshot.room, role: "HOST" as const, state: "PAUSED" as const },
    media: { mediaId: "owned-clock-fixture", filename: "clock-scope.mp4", fileSize: 32768, container: "mp4", fullHash: "fixture", chunkSize: 32768, chunkCount: 1 },
    provider: { ...snapshot.provider, mode: "LOCAL_PERFECT" as const },
    sync: { ...snapshot.sync, roomState: "PAUSED" as const },
    player: { ...snapshot.player, state: "PAUSED" as const },
  } : view === "ready-countdown" ? {
    ...snapshot, screen: "READY_CHECK",
    provider: { ...snapshot.provider, mode: "LOCAL_PERFECT" as const },
    sync: { ...snapshot.sync, roomState: "READYCHECK",
      pendingOperation: { kind: "PLAY", targetPositionMs: 0, executeAtHostMonoUs: 1, executeAtWallMs: Date.now() - 1000, committed: false } },
    player: { ...snapshot.player, state: "PAUSED" as const },
  } : params.has("fdiag") ? {
    ...snapshot,
    network: { ...snapshot.network, path: "Listening on 192.0.2.42:31337" },
    media: { filename: "/isolated/DIAGNOSTIC_PRIVATE_TITLE.mp4", fileSize: 54321 } as NonNullable<AppSnapshot["media"]>,
    provider: { ...snapshot.provider, url: "https://fixture.invalid/DIAGNOSTIC_PRIVATE_QUERY?token=DIAGNOSTIC_PRIVATE_TOKEN" },
    callSignals: [{ signalType: "OFFER", data: "DIAGNOSTIC_PRIVATE_SDP", createdHostTimeUs: 1 }],
    chat: [{ id: "DIAGNOSTIC_PRIVATE_ID", sender: "DIAGNOSTIC_PRIVATE_NAME", body: "DIAGNOSTIC_PRIVATE_CHAT", createdHostTimeUs: 1 }],
  } : snapshot);
  const [note, setNote] = useState("");
  const [call, setCall] = useState({ ...createCallTileSessionState(), isHidden: true });
  const chat = useRoomChat(state, setState);
  const [error, setError] = useState(params.has("error") ? "Movie Party could not start Tailscale. Open it from your apps, then try again." : null);
  const [fullscreenDemo, setFullscreenDemo] = useState(false);
  const modes = useRoomModes(view === "call-modes" ? state : null, setState, () => {
    setNote("capture-stopped");
    return () => undefined;
  });
  useEffect(() => {
    const changed = () => { setFullscreenDemo(fullscreen); };
    window.addEventListener("fixture-fullscreen", changed);
    return () => { window.removeEventListener("fixture-fullscreen", changed); };
  }, []);
  useEffect(() => {
    if (view !== "ready-countdown") return;
    const evidence = (event: Event) => {
      const phase = (event as CustomEvent<string>).detail;
      setState((current) => {
        if (phase === "confirm") return { ...current, sync: { ...current.sync,
          pendingOperation: { kind: "PLAY", targetPositionMs: 0, executeAtHostMonoUs: 2,
            executeAtWallMs: Date.now() + 250, committed: true } } };
        if (phase === "roomPlaying") return { ...current, sync: { ...current.sync, roomState: "PLAYING", pendingOperation: null } };
        if (phase === "decoderPlaying") return { ...current, player: { ...current.player, state: "PLAYING" } };
        return current;
      });
    };
    window.addEventListener("m40a-countdown-evidence", evidence);
    return () => { window.removeEventListener("m40a-countdown-evidence", evidence); };
  }, [view]);
  useEffect(() => {
    if (view !== "ready-clock") return;
    type Projection = { readyVote: string; participants: Array<Pick<AppSnapshot["participants"][number],
      "connected" | "mediaReady" | "role" | "displayName">> };
    const evidence = (event: Event) => {
      const projection = (event as CustomEvent<Projection>).detail;
      setState(current => ({ ...current, readyVote: projection.readyVote,
        participants: current.participants.map((participant, index) => ({ ...participant, ...projection.participants[index] })) }));
    };
    window.addEventListener("m41g-clock-ready-evidence", evidence);
    return () => { window.removeEventListener("m41g-clock-ready-evidence", evidence); };
  }, [view]);
  const onBack = () => { setNote("back"); };
  const onAction = () => { setNote("accepted"); };
  let page;
  switch (view) {
    case "tailscale":
      page = <TailscaleSetupView readiness={offline} isRefreshing={false} openError={error}
        onRefresh={() => {setError(null); setNote("readiness-checked");}}
        onOpenSetup={(action) => { setNote(action); }} />;
      break;
    case "first":
      page = <FirstRunView onContinue={onAction} inviteNotice="An invitation is waiting." />;
      break;
    case "settings":
      page = <SettingsView snapshot={state} onBack={onBack} onSnapshot={setState} />;
      break;
    case "manual-lobby":
    case "lobby":
      page = <LobbyView snapshot={state} chat={chat} onBack={onBack} onReady={onAction}
        onCinema={onAction} onToggleSharedControls={onAction} onSnapshot={setState}
        callTileSession={call} onCallTileSessionChange={setCall} />;
      break;
    case "ready-countdown":
      page = <ReadyCheckView snapshot={state} onRequestCountdown={onAction}
        onStarted={() => { setNote((previous) => previous + "entered"); }}
        onBack={onBack} callTileSession={call} onCallTileSessionChange={setCall} />;
      break;
    case "ready-clock":
    case "ready":
      page = <ReadyCheckView snapshot={state} onRequestCountdown={onAction} onStarted={onAction}
        onBack={onBack} callTileSession={call} onCallTileSessionChange={setCall} />;
      break;
    case "schedule":
      page = <ScheduleView snapshot={state} friends={[]} onBack={onBack} onScheduled={onAction} />;
      break;
    case "end":
      page = <EndPartyConfirmView isHost error={null} onCancel={onBack} onConfirm={onAction} />;
      break;
    case "invite":
      page = <IncomingInvitation title="Friend invitation"
        description="This is a synthetic incoming invitation. Review it before deciding."
        openLabel="Review invitation"
        onOpen={async () => { await Promise.resolve(); onAction(); }}
        onDismiss={async () => { await Promise.resolve(); onBack(); }} />;
      break;
    case "call-modes":
      page = <div data-testid="room-fixture-scene" data-fullscreen={fullscreenDemo}>
        <CinemaView snapshot={state} chat={chat} onSnapshot={setState}
          onLeave={onBack} callTileSession={call} onCallTileSessionChange={setCall}
          roomModes={<RoomModeControls modes={modes} fullscreen />}
          call={{ ...idleRoomCall, mic: state.call.microphone.enabled }} />
      </div>;
      break;
    case "cinema":
      // Chrome + the production overlay on a black matte, not libmpv footage.
      page = <main className="cinema-shell"><div className="movie-surface"><div className="movie-frame" />
        <ReconnectOverlay peerName="Isolated friend" isReconnecting isHost={false} onKeepWaiting={onBack} onContinueWithoutGuest={onAction} /></div></main>;
      break;
    case "error":
      page = <ErrorScreenView code="MP-NET-003" message="The connection was interrupted. Check your network and try again."
        technicalDetails="Synthetic data only" actions={[{ label: "Try again", onClick: onAction }]} />;
      break;
    default:
      page = <LoadingState title="Preparing your cinema" message="Movie Party is getting the room ready." />;
  }
  return <>{page}<output className="sr-only" data-testid="m31b-fixture-note">{note}</output>
    {view === "ready-clock" && <output className="sr-only" data-testid="m41g-clock-projected">{state.participants.map(p => [p.displayName, p.connected, p.mediaReady].join(":")).join("|")}</output>}</>;
}
const root = document.getElementById("root");
if (root) createRoot(root).render(<MotionProvider><Fixture /></MotionProvider>);
